"""One GitHub login on several machines, with the released `gh`."""

import threading
import time

import jeepney
import pytest
from jeepney.io.blocking import open_dbus_connection

from conftest import BUS_NAME, HOST, SERVICE, wait_until


@pytest.fixture
def three(machines):
    """Two machines that share Alice's logins, and one that was not given them."""
    members = [machines("one"), machines("two")]
    return [*members, machines("outsider", shared=False)]


def test_acceptance_sign_in_once_renew_anywhere_sign_out_everywhere(three, github):
    one, two, outsider = three
    one.sign_in()
    for machine in [two, outsider]:
        machine.name_account()
    login = one.login()
    assert login in github.valid
    assert two.login() == login
    assert outsider.login() is None
    assert not [path for path in one.home.rglob("*") if path.is_file() and login.encode() in path.read_bytes()]

    one.store("private", "service", "elsewhere")
    assert two.lookup("service", "elsewhere") is None

    # The login has expired by the time it is next used, on the second.
    github.lifetime = 1
    one.sign_in()
    github.lifetime = 28800
    assert two.use_github() == "alice"
    assert github.renewed == 1
    renewed = two.login()
    assert renewed != login
    assert one.login() == renewed
    assert one.use_github() == "alice"
    assert (github.renewed, github.rejected) == (1, 0)

    one.sign_out()
    assert two.login() is None
    assert two.shared_login() is None
    assert renewed not in github.valid


def test_an_older_private_login_is_not_served_and_does_not_come_back(machines, github):
    machine = machines("one", shared=False, private="keyrings/older")
    machine.sign_in()
    private = machine.login()
    machine.stop()
    machine = machines("again", private="keyrings/older")
    machine.name_account()
    assert machine.login() is None
    machine.sign_in()
    assert machine.login() not in [None, private]
    machine.sign_out()
    assert machine.login() is None
    assert machine.shared_login() is None


def test_signing_out_with_both_kinds_of_login_ends_the_shared_one(three, github):
    one, two, _ = three
    github.expiring = False
    one.sign_in("--no-expiring")
    github.expiring = True
    two.sign_in()
    assert two.shared_login() is not None
    one.sign_out()
    assert two.login() is None
    assert two.shared_login() is None


def test_two_machines_that_renew_at_once_stay_signed_in(three, github):
    """The second is refused, waits, and removes the login just before the
    first saves the renewed one."""
    one, two, _ = three
    two.name_account()
    github.lifetime = 1
    one.sign_in()
    github.lifetime = 28800
    old = one.login()
    granted, second_is_done = threading.Event(), threading.Event()

    def hold_the_answer():
        granted.set()
        assert second_is_done.wait(20)

    github.before_renewal_is_answered = hold_the_answer
    renewing = threading.Thread(target=one.use_github)
    renewing.start()
    assert granted.wait(20)
    assert two.use_github(ok=False) is None
    assert github.rejected == 1
    assert two.shared_login() is None, "gh removed the login it was refused with"
    second_is_done.set()
    renewing.join()
    renewed = one.login()
    assert renewed not in [None, old]
    assert two.login() == renewed
    assert two.use_github() == "alice"


class Client:
    """A program that keeps its connection open between reading and deleting,
    as gh does."""

    def __init__(self, machine):
        self.connection = open_dbus_connection(bus=machine.env["DBUS_SESSION_BUS_ADDRESS"])

    def call(self, path, interface, member, signature=None, body=()):
        address = jeepney.DBusAddress(path, BUS_NAME, f"org.freedesktop.Secret.{interface}")
        return self.connection.send_and_get_reply(jeepney.new_method_call(address, member, signature, body), timeout=30)

    def find(self):
        attributes = {"service": SERVICE, "username": "alice"}
        reply = self.call("/org/freedesktop/secrets", "Service", "SearchItems", "a{ss}", (attributes,))
        return reply.body[0][0]

    def read(self):
        _, session = self.call("/org/freedesktop/secrets", "Service", "OpenSession", "sv", ("plain", ("s", ""))).body
        secret = self.call(self.find(), "Item", "GetSecret", "o", (session,)).body[0]
        self.call(session, "Session", "Close")
        return bytes(secret[2]).decode()

    def delete(self):
        """Whether the keyring deleted the login."""
        reply = self.call(self.find(), "Item", "Delete")
        if reply.header.message_type is jeepney.MessageType.method_return:
            return True
        assert "changed after it was read" in reply.body[0]
        return False


def stale(machines, github, idle="60s"):
    """A client that read a login which another machine has since renewed."""
    one, two = machines("one"), machines("two", idle=idle)
    one.sign_in()
    client = Client(two)
    client.read()
    one.sign_in()
    return one, two, client


@pytest.mark.parametrize("pause", [0, 3])
def test_an_out_of_date_login_cannot_delete_its_replacement(machines, github, pause):
    one, two, client = stale(machines, github, idle="1s")
    time.sleep(pause)
    renewed = one.login()
    assert not client.delete()
    assert one.login() == renewed
    # Having read the renewed login, it may delete it.
    client.read()
    assert client.delete()
    assert one.login() is None


def test_a_client_that_never_read_deletes_what_is_there(machines, github):
    one, two = machines("one"), machines("two")
    one.sign_in()
    assert Client(two).delete()
    assert one.login() is None


@pytest.mark.parametrize("how", ["sign out again", "clear the entry"])
def test_a_login_that_stayed_can_be_removed_and_a_second_account_stays(machines, github, how):
    one, two, client = stale(machines, github)
    assert not client.delete()
    github.user = "bob"
    two.sign_in()
    bob = two.login("bob")
    if how == "sign out again":
        two.name_account("alice", "bob", active="bob")
        two.sign_out("alice")
    else:
        two.run("secret-tool", "clear", "service", SERVICE, "username", "alice")
    assert two.shared_login() is None
    assert one.login() is None
    assert two.login("bob") == bob
    assert two.use_github() == "bob"
