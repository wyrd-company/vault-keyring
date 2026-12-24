"""Each client saves, reads, replaces and deletes a login, and the program
runs only while something uses it."""

import json
import subprocess

import pytest

from conftest import BUS_NAME, OPENBAO, wait_until


def test_secret_tool(machines):
    machine = machines("one")
    assert machine.lookup("service", "a", "username", "alice") is None
    machine.store("first", "service", "a", "username", "alice")
    machine.store("sécond", "service", "a", "username", "alice")
    machine.store("other", "service", "b", "username", "alice")
    assert machine.lookup("service", "a", "username", "alice") == "sécond"
    found = machine.run("secret-tool", "search", "--all", "username", "alice")
    assert found.stdout.count("label = a login") == 2
    machine.run("secret-tool", "clear", "service", "a", "username", "alice")
    assert machine.lookup("service", "a", "username", "alice") is None
    assert machine.lookup("service", "b", "username", "alice") == "other"


def test_docker_helper(machines):
    machine = machines("one")
    helper = "docker-credential-secretservice"
    server = "https://registry.test/v2/"
    for secret in ["first", "second"]:
        machine.run(helper, "store", stdin=json.dumps({"ServerURL": server, "Username": "alice", "Secret": secret}))
    assert json.loads(machine.run(helper, "get", stdin=server).stdout) == {"ServerURL": server, "Username": "alice", "Secret": "second"}
    # The helper lists an entry by its label.
    assert json.loads(machine.run(helper, "list").stdout) == {f"Registry credentials for {server}": "alice"}
    machine.run(helper, "erase", stdin=server)
    assert "credentials not found" in machine.run(helper, "get", stdin=server, ok=False).stdout


def test_python_keyring(machines):
    machine = machines("one")
    keyring = ["python3", "-m", "keyring"]
    for secret in ["first", "second"]:
        machine.run(*keyring, "set", "service", "alice", stdin=secret)
    assert machine.run(*keyring, "get", "service", "alice").stdout.strip() == "second"
    machine.run(*keyring, "del", "service", "alice")
    assert machine.run(*keyring, "get", "service", "alice", ok=False).returncode == 1


def test_a_login_outlives_the_machine_and_is_not_on_its_disk(machines):
    old = machines("old", private="keyrings/outlives")
    old.store("a-secret-text", "service", "a")
    assert not [path for path in old.home.rglob("*") if path.is_file() and b"a-secret-text" in path.read_bytes()]
    assert "a-secret-text" not in old.keyring_log()
    old.stop()
    new = machines("new", private="keyrings/outlives")
    assert new.lookup("service", "a") == "a-secret-text"


def test_it_runs_only_while_something_uses_it(machines):
    machine = machines("one", idle="1s", register=False)
    assert not machine.has_process()
    # To register, the bus starts it once.
    machine.register()
    wait_until(lambda: not machine.has_process(), "the process that proved the registration has exited")
    machine.store("first", "service", "a")
    assert machine.has_process()
    wait_until(lambda: not machine.has_process(), "the idle process has exited")
    assert machine.lookup("service", "a") == "first"


def test_an_unreachable_openbao_is_an_error_and_not_an_absent_login(machines):
    machine = machines("one", register=False)
    config = json.loads(machine.config.read_text())
    config["vault"]["address"] = "http://127.0.0.1:1"
    machine.config.write_text(json.dumps(config))
    machine.register()
    result = machine.run("secret-tool", "lookup", "service", "a", ok=False)
    assert result.returncode == 1
    assert "cannot reach OpenBao at http://127.0.0.1:1" in result.stderr


# register

OWN_THE_NAME = f"""
import time
from jeepney.bus_messages import message_bus
from jeepney.io.blocking import open_dbus_connection
bus = open_dbus_connection()
bus.send_and_get_reply(message_bus.RequestName("{BUS_NAME}"))
time.sleep(60)
"""


def service_file(machine):
    return machine.home / f".local/share/dbus-1/services/{BUS_NAME}.service"


def test_register_is_safe_to_repeat_and_says_when_a_process_keeps_its_settings(machines):
    machine = machines("one", register=False)
    assert "keeps its settings" not in machine.register().stdout
    first = service_file(machine).read_text()
    assert f"Name={BUS_NAME}\nExec=/usr/local/bin/vault-keyring serve\n" in first
    again = machine.register().stdout
    assert "keeps its settings until it exits" in again and "not checked" in again
    assert service_file(machine).read_text() == first


def test_register_claims_nothing_about_the_bus_while_a_process_runs(machines, tmp_path):
    machine = machines("one", idle="1s")
    config = tmp_path / "elsewhere/vault-keyring/config.yml"
    config.parent.mkdir(parents=True)
    machine.config.rename(config)
    env = {"XDG_CONFIG_HOME": str(tmp_path / "elsewhere")}
    result = machine.run("vault-keyring", "register", env=env)
    assert "not checked" in result.stdout and "now starts" not in result.stdout
    wait_until(lambda: not machine.has_process(), "the running process has exited")
    assert machine.run("vault-keyring", "register", env=env, ok=False).returncode == 1


def test_register_keeps_the_link_that_a_package_manager_moves(machines, tmp_path):
    machine = machines("one", register=False)
    link = tmp_path / "with space" / "vault-keyring"
    link.parent.mkdir()
    link.symlink_to("/usr/local/bin/vault-keyring")
    machine.run(str(link), "register")
    assert f"Exec='{link}' serve" in service_file(machine).read_text()
    machine.store("first", "service", "a")
    assert machine.lookup("service", "a") == "first"
    machine.run(str(link), "register")


def test_register_ignores_the_shell_and_changes_nothing_when_the_files_are_incomplete(machines):
    machine = machines("one", register=False)
    config = json.loads(machine.config.read_text())
    del config["vault"]
    machine.config.write_text(json.dumps(config))
    env = {"BAO_ADDR": OPENBAO, "BAO_TOKEN": "root"}
    machine.run("vault-keyring", "config", "validate", env=env)
    result = machine.run("vault-keyring", "register", env=env, ok=False)
    assert result.returncode == 2
    assert "vault.address: is required" in result.stderr
    assert not service_file(machine).exists()


@pytest.mark.parametrize("how", ["running", "registered"])
def test_register_never_takes_over_from_another_keyring(machines, how):
    machine = machines("one", register=False)
    if how == "running":
        other = subprocess.Popen(["python3", "-c", OWN_THE_NAME], env=machine.env)
        wait_until(machine.has_process, "the other keyring is up")
        expected = "python3, process"
    else:
        other = None
        service_file(machine).parent.mkdir(parents=True)
        service_file(machine).write_text(f"[D-BUS Service]\nName={BUS_NAME}\nExec=/usr/bin/gnome-keyring-daemon --start\n")
        expected = "gnome-keyring-daemon"
    before = service_file(machine).read_text() if service_file(machine).exists() else None
    result = machine.run("vault-keyring", "register", ok=False)
    assert result.returncode == 1
    assert "another program already provides the keyring" in result.stderr and expected in result.stderr
    assert (service_file(machine).read_text() if service_file(machine).exists() else None) == before
    if other:
        other.kill()
        other.wait()


def test_register_fails_when_the_bus_uses_another_service_file(machines, tmp_path):
    machine = machines("one", register=False)
    # The bus was started with another XDG_DATA_HOME, which has a provider.
    other = tmp_path / "other.py"
    other.write_text("#!/usr/bin/python3\n" + OWN_THE_NAME)
    other.chmod(0o755)
    services = machine.home / ".local/share/dbus-1/services"
    services.mkdir(parents=True)
    (services / f"{BUS_NAME}.service").write_text(f"[D-BUS Service]\nName={BUS_NAME}\nExec={other}\n")
    env = {"XDG_DATA_HOME": str(tmp_path / "elsewhere")}
    result = machine.run("vault-keyring", "register", env=env, ok=False)
    assert result.returncode == 1
    assert "the session bus uses another program" in result.stderr and "XDG_DATA_HOME" in result.stderr


def test_register_fails_when_the_program_cannot_run_in_the_environment_of_the_bus(machines, tmp_path):
    machine = machines("one", register=False)
    env = {"XDG_CONFIG_HOME": str(tmp_path / "elsewhere")}
    config = tmp_path / "elsewhere/vault-keyring/config.yml"
    config.parent.mkdir(parents=True)
    machine.config.rename(config)
    result = machine.run("vault-keyring", "register", env=env, ok=False)
    assert result.returncode == 1
    assert "StartServiceByName" in result.stderr
