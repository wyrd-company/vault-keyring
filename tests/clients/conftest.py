"""Machines for the end-to-end tests: each has its own session bus, home
directory and OpenBao token, and shares nothing else with the others."""

import http.server
import json
import os
import pathlib
import secrets
import subprocess
import threading
import time
import urllib.parse
import urllib.request

import pytest

HOST = "github.localhost"
SERVICE = f"gh:_refreshable:{HOST}"
BUS_NAME = "org.freedesktop.secrets"
ROOT_TOKEN = "root"
OPENBAO = "http://127.0.0.1:8200"


def openbao(method, path, body=None):
    """One request to OpenBao as its administrator."""
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(f"{OPENBAO}/v1/{path}", data, {"X-Vault-Token": ROOT_TOKEN}, method=method)
    with urllib.request.urlopen(request, timeout=10) as response:
        return json.loads(response.read() or b"null")


def wait_until(check, what, timeout=10):
    end = time.monotonic() + timeout
    while not check():
        assert time.monotonic() < end, f"timed out waiting until {what}"
        time.sleep(0.02)


@pytest.fixture(scope="session", autouse=True)
def openbao_server():
    server = subprocess.Popen(
        ["bao", "server", "-dev", f"-dev-root-token-id={ROOT_TOKEN}", "-dev-listen-address=127.0.0.1:8200"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )

    def is_up():
        try:
            openbao("GET", "sys/health")
            return True
        except OSError:
            return False

    wait_until(is_up, "OpenBao is up")
    openbao("POST", "sys/mounts/kv", {"type": "kv", "options": {"version": "2"}})

    def is_ready():
        try:
            openbao("POST", "kv/data/ready", {"data": {}})
            return True
        except OSError:
            return False

    wait_until(is_ready, "the KV engine is ready")
    yield
    server.kill()


class GitHub:
    """A stand-in for GitHub's sign-in. A refresh token works once, and
    presenting a spent one fails and leaves its replacement valid: the
    assumption in docs/assumptions."""

    def __init__(self):
        self.lock = threading.Lock()
        self.reset()

    def reset(self):
        self.user = "alice"
        self.lifetime = 28800
        self.valid = {}  # access token -> user
        self.unspent = {}  # refresh token -> user
        self.rejected = 0
        self.renewed = 0
        self.expiring = True
        # Runs after a renewal is granted and before gh is told.
        self.before_renewal_is_answered = lambda: None

    def issue(self, user):
        access, refresh = f"gho_{secrets.token_hex(18)}", f"ghr_{secrets.token_hex(18)}"
        self.valid[access] = user
        token = {"access_token": access, "token_type": "bearer", "scope": "gist,read:org,repo"}
        if self.expiring:
            self.unspent[refresh] = user
            token |= {"refresh_token": refresh, "expires_in": self.lifetime, "refresh_token_expires_in": 15897600}
        return token

    def answer(self, method, path, authorization, form):
        if path == "/login/device/code":
            return 200, {"device_code": "d", "user_code": "AAAA-BBBB", "verification_uri": f"http://{HOST}/login/device", "expires_in": 900, "interval": 0}
        if path == "/login/oauth/access_token":
            if form.get("grant_type") != "refresh_token":
                with self.lock:
                    return 200, self.issue(self.user)
            with self.lock:
                user = self.unspent.pop(form["refresh_token"], None)
                if user is None:
                    self.rejected += 1
                    return 200, {"error": "bad_refresh_token", "error_description": "The refresh token passed is incorrect or expired."}
                self.renewed += 1
                token = self.issue(user)
            self.before_renewal_is_answered()
            return 200, token
        if method == "DELETE" and path.startswith("/applications/"):
            with self.lock:
                return (204, None) if self.valid.pop(form.get("access_token"), None) else (404, {"message": "Not Found"})
        user = self.valid.get(authorization.removeprefix("token ").removeprefix("Bearer "))
        if user is None:
            return 401, {"message": "Bad credentials"}
        if path == "/graphql":
            return 200, {"data": {"viewer": {"login": user}}}
        return 200, {"login": user}


@pytest.fixture(scope="session")
def github_server():
    stand_in = GitHub()

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def handle_any(self):
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
            is_json = body.startswith("{")
            form = json.loads(body) if is_json else dict(urllib.parse.parse_qsl(body))
            path = urllib.parse.urlsplit(self.path).path
            status, answer = stand_in.answer(self.command, path, self.headers.get("Authorization", ""), form)
            data = b"" if answer is None else json.dumps(answer).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("X-OAuth-Scopes", "gist, read:org, repo")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_GET = do_POST = do_DELETE = do_PATCH = handle_any

        def log_message(self, *_):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 80), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    yield stand_in
    server.shutdown()


@pytest.fixture
def github(github_server):
    github_server.reset()
    return github_server


class Machine:
    def __init__(self, root, name, private, shared, people, idle):
        self.name = name
        self.home = root / name
        self.config = self.home / ".config/vault-keyring/config.yml"
        self.config.parent.mkdir(parents=True)
        policy = "".join(
            f'path "kv/data/{path}/*" {{ capabilities = ["create", "read", "update"] }}\n'
            f'path "kv/metadata/{path}/*" {{ capabilities = ["create", "update", "list"] }}\n'
            for path in [private, *([people] if shared else [])]
        )
        openbao("PUT", f"sys/policies/acl/{root.name}-{name}", {"policy": policy})
        token = openbao("POST", "auth/token/create", {"policies": [f"{root.name}-{name}"], "no_default_policy": True})
        (self.config.parent / "token").write_text(token["auth"]["client_token"])
        # Every machine has the same shared stores: policy alone decides.
        self.config.write_text(json.dumps({
            "vault": {"address": OPENBAO, "auth": {"mode": "token", "token": {"file": "token"}}},
            "private": {"mount": "kv", "path": private},
            "shared": [{"name": "alice", "mount": "kv", "path": people, "match": [{"service": "gh:_refreshable:*", "username": "alice"}]}],
            "idle-timeout": idle,
        }))
        self.env = {
            "HOME": str(self.home),
            # Without it the bus reads the home directory of the account.
            "XDG_DATA_HOME": str(self.home / ".local/share"),
            "PATH": os.environ["PATH"],
            "DBUS_SESSION_BUS_ADDRESS": "",
            "PYTHON_KEYRING_BACKEND": "keyring.backends.SecretService.Keyring",
            "GH_NO_UPDATE_NOTIFIER": "1",
        }
        # As a bus that was running before the keyring was installed.
        self.log = open(root / f"{name}.log", "w+")
        self.bus = subprocess.Popen(
            ["dbus-daemon", "--session", "--nofork", "--print-address"], env=self.env, stdout=subprocess.PIPE, stderr=self.log, text=True
        )
        self.env["DBUS_SESSION_BUS_ADDRESS"] = self.bus.stdout.readline().strip()

    def run(self, *command, stdin=None, ok=True, env=None):
        result = subprocess.run(command, env=self.env | (env or {}), input=stdin, capture_output=True, text=True, timeout=30)
        if ok:
            assert result.returncode == 0, f"{self.name}: {' '.join(command)}\n{result.stdout}{result.stderr}\n{self.keyring_log()}"
        return result

    def register(self):
        return self.run("vault-keyring", "register")

    def has_process(self):
        owner = self.run("dbus-send", "--session", "--print-reply=literal", "--dest=org.freedesktop.DBus", "/", "org.freedesktop.DBus.NameHasOwner", f"string:{BUS_NAME}")
        return "true" in owner.stdout

    def keyring_log(self):
        self.log.flush()
        self.log.seek(0)
        return self.log.read()

    # gh

    def sign_in(self, *flags):
        return self.run("gh", "auth", "login", "--hostname", HOST, "--web", "--git-protocol", "https", "--skip-ssh-key", *flags)

    def name_account(self, *users, active="alice"):
        """What the setup script does: names an account, and no login."""
        hosts = self.home / ".config/gh/hosts.yml"
        hosts.parent.mkdir(parents=True, exist_ok=True)
        hosts.write_text(f"{HOST}:\n    user: {active}\n    users:\n" + "".join(f"        {user}:\n" for user in users or ["alice"]))

    def login(self, user="alice"):
        """The login that gh finds, without renewing it."""
        result = self.run("gh", "auth", "token", "--hostname", HOST, "--user", user, "--no-refresh", ok=False)
        if result.returncode == 0:
            return result.stdout.strip()
        assert "no oauth token found" in result.stderr, result.stderr
        return None

    def use_github(self, ok=True):
        result = self.run("gh", "api", "--hostname", HOST, "user", ok=ok)
        return json.loads(result.stdout)["login"] if result.returncode == 0 else None

    def sign_out(self, user="alice", ok=True):
        return self.run("gh", "auth", "logout", "--hostname", HOST, "--user", user, ok=ok)

    # secret-tool

    def lookup(self, *attributes):
        """None when there is no such entry. An error is not absence."""
        result = self.run("secret-tool", "lookup", *attributes, ok=False)
        if result.returncode == 0:
            return result.stdout
        assert result.stderr == "", result.stderr
        return None

    def shared_login(self):
        return self.lookup("service", SERVICE, "username", "alice")

    def store(self, secret, *attributes):
        self.run("secret-tool", "store", "--label=a login", *attributes, stdin=secret)

    def stop(self):
        self.bus.kill()
        self.bus.wait()


@pytest.fixture
def machines(tmp_path):
    """Makes machines. Those of one test share a store, unless told not to."""
    made = []

    def make(name, shared=True, private=None, idle="60s", register=True):
        private = private or f"keyrings/{tmp_path.name}/machines/{name}"
        machine = Machine(tmp_path, name, private, shared, f"keyrings/{tmp_path.name}/people/alice", idle)
        made.append(machine)
        if register:
            machine.register()
        return machine

    yield make
    for machine in made:
        machine.stop()
