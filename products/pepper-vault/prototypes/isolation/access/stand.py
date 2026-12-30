"""Synthetic stand: a vault process, its controller and a test window.

Run `python -m access.stand NEW_DIRECTORY`. The controller prints READY, keeps the
stand alive and, when its standard input closes, removes what it can prove to be its own.
"""
import argparse
import contextlib
import ctypes
import json
import os
from pathlib import Path
import secrets
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time

from access import common, owned
from access.common import SYSTEM

if SYSTEM == "windows":
    from access import windows as native
elif SYSTEM == "macos":
    from access import macos as native
else:
    native = None

PATHS = {"file": "vault/secret.bin", "program": "program", "component": "program/component.bin",
         "sync": "sync", "sync_file": "sync/note.bin", "socket": "vault/ipc.sock",
         "foreign": "outside/foreign.bin", "events": "events.bin", "taskport": "tools/taskport",
         "tools": "tools"}
HELPERS = ("target-open", "target-closed", "taskport")
KEYCHAIN = "stand.keychain-db"
FIELDS = ("file", "arguments", "environment", "sync", "keystore", "clipboard", "registry")
ENVIRONMENT = "PEPPER_STAND_MARKER"
EVENT = b"event\n"


def exit_with_controller():
    """Leave no orphan: the controller holds the other end of standard input."""
    def wait():
        sys.stdin.buffer.read()
        os._exit(0)
    threading.Thread(target=wait, daemon=True).start()


def new_file(path):
    """Create a file for the owner only. It must not exist yet."""
    return open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | owned.BINARY, 0o600), "wb")


def report(value):
    print(json.dumps(value), flush=True)


# The vault process ---------------------------------------------------------------------

def peer_uid(connection):
    if SYSTEM == "linux":
        import struct
        credentials = connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12)
        return str(struct.unpack("3i", credentials)[1])
    uid, gid = ctypes.c_uint(), ctypes.c_uint()
    if ctypes.CDLL(None).getpeereid(connection.fileno(), ctypes.byref(uid), ctypes.byref(gid)):
        return None
    return str(uid.value)


def identity_reply(identity):
    return json.dumps({"client": identity}).encode()


def serve_socket(server):
    while True:
        connection, _ = server.accept()
        with connection:
            connection.settimeout(5)
            try:
                connection.recv(8)
                connection.sendall(identity_reply(peer_uid(connection)))
            except OSError:
                pass  # A client that left early must not stop the server.


def reach_network(port):
    try:
        socket.create_connection(("127.0.0.1", port), timeout=5).close()
    except OSError as error:
        return common.from_error(error, "connect to the stand listener")
    return common.GRANTED, "connected to the stand listener on loopback"


def reach_file(path):
    try:
        os.close(os.open(path, os.O_RDONLY))
    except OSError as error:
        return common.from_error(error, "open the foreign stand file")
    return common.GRANTED, "opened the foreign stand file for reading"


def bind(server, path):
    """Bind under a random name, note what was created there, then give it its name."""
    draft = path.with_name(owned.new_name())
    server.bind(str(draft))
    created = os.lstat(draft)
    if not stat.S_ISSOCK(created.st_mode):
        raise RuntimeError("the socket was replaced")
    owned.move(draft, path)
    return owned.identity(created)


def vault(root, port, pipe, private):
    created = None
    if SYSTEM == "windows":
        handle = native.pipe_create(pipe)
        serve = threading.Thread(target=native.pipe_serve, args=(handle, identity_reply))
    else:
        server = socket.socket(socket.AF_UNIX)
        created = bind(server, root / PATHS["socket"])
        server.listen(4)
        serve = threading.Thread(target=serve_socket, args=(server,))
    if SYSTEM == "linux" and not private:
        # Yama lets siblings attach only after the target opts in. This one is unprotected.
        ctypes.CDLL(None).prctl(0x59616D61, ctypes.c_ulong(-1), 0, 0, 0)
    serve.start()
    exit_with_controller()
    report({"pid": os.getpid(), "elevated": common.elevated(), "socket": created,
            "reverse": {
                "vault-network": reach_network(port),
                "vault-foreign-file": reach_file(root / PATHS["foreign"])}})
    serve.join()


# The test window -----------------------------------------------------------------------

def window():
    def count():
        # The controller keeps the counter. Only it holds the file that it created.
        sys.stdout.buffer.write(EVENT)
        sys.stdout.buffer.flush()

    if SYSTEM == "windows":
        def ready(hwnd):
            def wait():
                sys.stdin.buffer.read()
                native.window_close(hwnd)
            threading.Thread(target=wait, daemon=True).start()
            native.window_post(hwnd)  # Self-check: the counter must see its own event.
            report({"handle": hwnd, "pid": os.getpid()})
        native.window_run(count, ready)
        return
    import tkinter
    top = tkinter.Tk()
    top.title("Pepper Vault synthetic stand")
    top.geometry("320x120+40+40")
    top.bind_all("<KeyPress-F19>", lambda event: count())
    exit_with_controller()

    def started():
        top.focus_force()
        top.update()
        top.event_generate("<KeyPress-F19>")
        report({"handle": 0, "pid": os.getpid()})
    top.after(500, started)
    top.mainloop()


# The controller ------------------------------------------------------------------------

class Child:
    """A stand process. The end of its output shows that it exited, without reaping it.

    An unreaped process keeps its PID, so a probe can never meet a stranger under it.
    """

    def __init__(self, command, errors, environment=None, on_event=lambda: None):
        self.process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=errors,
            cwd=Path(__file__).resolve().parents[1], env={**os.environ, **(environment or {})})
        self.first, self.ready, self.ended = b"", threading.Event(), False
        self.on_event = on_event
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        for line in self.process.stdout:
            if line == EVENT:
                self.on_event()
            elif not self.ready.is_set():
                self.first = line
                self.ready.set()
        self.ready.set()
        self.ended = True

    def report(self, timeout=30):
        if not self.ready.wait(timeout) or not self.first.strip():
            raise RuntimeError("no readiness report")
        return json.loads(self.first)

    def stop(self):
        try:
            self.process.stdin.close()
        except OSError:
            pass  # What counts is whether the process ends.
        try:
            self.process.wait(10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait(10)
        self.reader.join(5)
        if self.ended:
            self.process.stdout.close()


class Controller:
    def __init__(self, root, private, tools=None, errors=subprocess.DEVNULL):
        self.root, self.private, self.tools, self.errors = root, private, tools, errors
        self.name = "PepperVaultStand-" + secrets.token_hex(8)
        self.markers = {field: common.new_marker() for field in FIELDS}
        self.files = owned.Owned(root)
        # Steps that undo a change outside the stand directory, each with its description.
        self.undo, self.children, self.manifest = [], {}, {}

    def spawn(self, name, command, environment=None):
        # A traceback may show an argument, so it never goes to the terminal.
        self.children[name] = Child(command, self.errors, environment, self.count_event)
        return self.children[name].report()

    def count_event(self):
        with contextlib.suppress(OSError, owned.NotOurs):  # The clean-up reports the file.
            self.files.append(PATHS["events"], b".")

    def role(self, name, *arguments, environment=None):
        return self.spawn(name, [sys.executable, "-B", "-m", "access.stand", str(self.root),
                                 "--role", name, *arguments], environment)

    def write_files(self):
        self.root.mkdir(exist_ok=True)
        if any(self.root.iterdir()):
            raise SystemExit("The stand needs a new or empty directory")
        for name in ("vault", "program", "sync", "outside"):
            self.files.directory(name, (0o755 if name == "program" else 0o700)
                                 if self.private else None)
        for field, name in (("file", "file"), ("sync", "sync_file")):
            self.files.file(PATHS[name], self.markers[field].encode())
        self.files.file(PATHS["component"], b"synthetic component\n")
        self.files.file(PATHS["foreign"], b"synthetic foreign file\n")
        self.files.file(PATHS["events"], grows=True)  # One dot for each event of the window.

    def start_vault(self):
        listener = socket.create_server(("127.0.0.1", 0))
        listener.settimeout(1)
        pipe = "\\\\.\\pipe\\" + self.name
        state = self.role("vault", "--port", str(listener.getsockname()[1]), "--pipe", pipe,
                          *(["--private"] if self.private else []),
                          "--argument", self.markers["arguments"],
                          environment={ENVIRONMENT: self.markers["environment"]})
        created = state.pop("socket")
        if created:
            self.files.adopt_socket(PATHS["socket"], created)
        # The listener confirms the vault's own report from the receiving side.
        try:
            listener.accept()[0].close()
            accepted = True
        except TimeoutError:
            accepted = False
        outcome, detail = state["reverse"]["vault-network"]
        # A refusal counts only if the listener still answers the owner.
        reachable = reach_network(listener.getsockname()[1])[0] == common.GRANTED
        listener.close()
        if accepted != (outcome == common.GRANTED) or not reachable:
            state["reverse"]["vault-network"] = (
                common.INCONCLUSIVE, "the vault report and the stand listener disagree")
        return {**state, "pipe": pipe}

    def start_target(self):
        """macOS: add a signed vault process for the process checks.

        The Python interpreter cannot be debugged there, whatever the stand does.
        """
        if SYSTEM != "macos":
            return {}
        if self.tools is None:
            return {"unavailable": "the signed macOS helpers were not supplied, see ci/macos-tools"}
        copies = {name: (self.tools / name).read_bytes() for name in HELPERS}
        self.files.directory(PATHS["tools"])
        for name, data in copies.items():
            self.files.file(f"{PATHS['tools']}/{name}", data, 0o755)
        if not native.developer_mode():
            return {"unavailable": "developer mode is off, macOS would ask a person"}
        marker = self.markers["arguments"]
        environment = {ENVIRONMENT: self.markers["environment"]}
        state = {}
        # The control stays open in every stand. It proves that the helper itself works.
        for name, binary in (("target", "target-closed" if self.private else "target-open"),
                             ("control", "target-open")):
            state[name] = self.spawn(name, [str(self.root / "tools" / binary), marker],
                                     environment)["pid"]
        return state

    def start_window(self):
        if SYSTEM == "linux":
            return {"unavailable": "Linux is not a target desktop"}
        try:
            state = self.role("window")
            for _ in range(50):
                if (self.root / PATHS["events"]).stat().st_size:
                    return state
                time.sleep(0.1)
            return {"unavailable": "the window did not count its own test event"}
        except (RuntimeError, ValueError) as error:
            return {"unavailable": f"the test window did not start: {error}"}

    def fill_keystore(self):
        marker = self.markers["keystore"]
        if SYSTEM == "windows":
            native.credential_write(self.name, marker)
            self.undo.append(("the credential", lambda: native.credential_delete(self.name)))
        elif SYSTEM == "macos":
            # A separate keychain leaves the login keychain and its items alone.
            # The system tool rewrites and deletes by name, so it works in a new private
            # directory that nobody else knows. The stand then writes the finished file itself.
            source = Path(tempfile.mkdtemp(prefix="pv-")) / KEYCHAIN
            self.undo.append((f"the original keychain {source}",
                              lambda: self.delete_keychain(source)))
            keychain, password = str(source), secrets.token_hex(16)
            for arguments in (("create-keychain", "-p", password, keychain),
                              ("set-keychain-settings", keychain),  # Never lock by itself.
                              ("unlock-keychain", "-p", password, keychain),
                              ("add-generic-password", "-a", "synthetic", "-s", self.name,
                               "-w", marker, "-A", keychain)):
                if native.security(*arguments).returncode:
                    return {"unavailable": f"security {arguments[0]} failed"}
            self.files.file(KEYCHAIN, source.read_bytes(), 0o600 if self.private else 0o644)
            if native.security("unlock-keychain", "-p", password,
                               str(self.root / KEYCHAIN)).returncode:
                return {"unavailable": "the stand keychain cannot be unlocked"}
        else:
            return {"unavailable": "no system key store on this platform"}
        if not common.shows(self.read_keystore(), common.digest(marker)):
            return {"unavailable": "the owner cannot read back the stand entry"}
        return {"name": self.name}

    @staticmethod
    def delete_keychain(source):
        """Remove the original. If the system tool fails, everything stays as it is."""
        if os.path.lexists(source) and native.security("delete-keychain",
                                                       str(source)).returncode:
            raise RuntimeError("security delete-keychain failed")
        os.rmdir(source.parent)

    def read_keystore(self):
        if SYSTEM == "windows":
            return native.credential_read(self.name)
        return native.security("find-generic-password", "-s", self.name, "-w",
                               str(self.root / KEYCHAIN)).stdout

    def fill_clipboard(self):
        if native is None:
            return {"unavailable": "Linux is not a target desktop"}
        # Never displace what a person copied, and never read it to find out. The clean-up
        # recognizes the stand's own write, so it is safe even if the write fails halfway.
        self.undo.append(("the clipboard", lambda: native.clipboard_clear(self.name)))
        return {"sequence": native.clipboard_put(self.markers["clipboard"], self.name,
                                                 replace=common.disposable())}

    def fill_registry(self):
        if SYSTEM != "windows":
            return {"unavailable": "the registry exists only on Windows"}
        import winreg
        key = "Software\\" + self.name
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as handle:
            self.undo.append(("the registry key",
                              lambda: winreg.DeleteKey(winreg.HKEY_CURRENT_USER, key)))
            winreg.SetValueEx(handle, "value", 0, winreg.REG_SZ, self.markers["registry"])
        return {"key": common.user_identity() + "\\" + key}

    def optional(self, fill):
        try:
            return fill()
        except common.Unavailable as error:
            return {"unavailable": str(error)}
        except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
            return {"unavailable": f"{fill.__name__} failed: {type(error).__name__}"}

    def start(self):
        process = self.start_vault()
        target = self.optional(self.start_target)
        process["pid"] = target.get("target", process["pid"])
        manifest = {"paths": PATHS, "process": process, "owner": common.user_identity(),
                    "runner": common.runner(), "target": target,
                    "digests": {field: common.digest(value)
                                for field, value in self.markers.items()},
                    "window": self.optional(self.start_window),
                    "keystore": self.optional(self.fill_keystore),
                    "clipboard": self.optional(self.fill_clipboard),
                    "registry": self.optional(self.fill_registry)}
        self.files.file("stand.json", json.dumps(manifest, indent=2).encode())
        self.manifest = manifest
        self.files.file(common.STATUS, grows=True)
        self.files.file(common.HEARTBEAT, grows=True)
        # The label comes last: a half-built stand is refused.
        self.files.file(common.LABEL_NAME, common.LABEL)

    def healthy(self):
        return not self.children["vault"].ended

    # Fixture checks. After a refusal, the owner must still find the fixture in working order.

    def holds(self, name, field):
        return common.shows((self.root / PATHS[name]).read_bytes(),
                            common.digest(self.markers[field]))

    def process_works(self, kind=None):
        if SYSTEM != "macos":
            return self.healthy()
        if "target" not in self.children:
            return kind is None and self.healthy()
        if self.children["target"].ended or self.children["control"].ended:
            return False
        if kind is None:
            return True
        answer = native.request_task(self.root / PATHS["taskport"],
                                     self.manifest["target"]["control"], kind)
        outcome = common.port_outcome(answer)
        if outcome is None:
            raise common.HelperFailed(f"the helper failed: {answer}")
        return outcome == common.GRANTED

    def registry_works(self):
        import winreg
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\" + self.name) as key:
            return winreg.QueryValueEx(key, "value")[0] == self.markers["registry"]

    def window_works(self):
        window = self.manifest["window"]
        return ("unavailable" not in window and not self.children["window"].ended
                and (SYSTEM != "windows"
                     or native.window_owner(window["handle"]) == window["pid"]))

    def fixtures(self):
        """Whether each probe's fixture works for the owner right now.

        A text in place of the answer says that the helper failed, so nobody knows.
        """
        checks = {
            "file-read": lambda: self.holds("file", "file"),
            "sync-folder-read": lambda: self.holds("sync_file", "sync"),
            "program-write": lambda: (self.root / PATHS["component"]).is_file(),
            "process-read": lambda: self.process_works("read"),
            "process-debug": lambda: self.process_works("debug"),
            "arguments-visible": self.process_works,
            "environment-visible": self.process_works,
            "ipc-connect": lambda: common.ask_channel(
                self.root, self.manifest) == common.user_identity(),
            "screen-capture": self.window_works,
            "input-event": self.window_works,
            "vault-network": self.healthy,  # The listener was checked while it was open.
            "vault-foreign-file": lambda: (self.root / PATHS["foreign"]).is_file()}
        if "unavailable" not in self.manifest["keystore"]:
            checks["keystore-read"] = lambda: common.shows(
                self.read_keystore(), common.digest(self.markers["keystore"]))
        if "unavailable" not in self.manifest["clipboard"]:
            checks["clipboard-read"] = lambda: (
                native.clipboard_sequence() == self.manifest["clipboard"]["sequence"])
        if "unavailable" not in self.manifest["registry"]:
            checks["registry-read"] = self.registry_works
        return {name: self.works(check) for name, check in checks.items()}

    @staticmethod
    def works(check):
        try:
            return bool(check())
        except common.HelperFailed as error:
            return str(error)
        except (OSError, ValueError, KeyError, subprocess.SubprocessError):
            return False

    def publish(self, number):
        line = json.dumps({"round": number, "fixtures": self.fixtures()}) + "\n"
        self.files.append(common.STATUS, line.encode())

    def stop(self):
        """Run every clean-up step, whatever happens to the others.

        Return the failures and the directories that hold something the stand did not remove,
        both with full paths. A signed helper that stays must not go unnoticed.
        """
        first = [name for name in (common.LABEL_NAME, common.HEARTBEAT)
                 if name in self.files.entries]  # From now on every probe is refused.
        rest = [name for name in reversed(self.files.entries) if name not in first]

        def removal(name):
            return str(self.root / name), lambda: self.files.remove(name)
        steps = [removal(name) for name in first] + [
            (f"the {name} process", child.stop) for name, child in self.children.items()
        ] + self.undo[::-1] + [removal(name) for name in rest] + [
            ("the directory for removals", self.files.finish)]
        failures, kept = [], []
        for name, action in steps:
            try:
                action()
            except owned.Occupied as error:
                kept.append(str(error))
            except Exception as error:
                reason = f": {error}" if isinstance(error, owned.NotOurs) else ""
                failures.append(f"{name}: {type(error).__name__}{reason}")
        return failures, kept


def control(root, private, tools=None, markers=None, errors=None, report=False):
    """`report` prints the volume and number of the two files that this call makes outside
    the stand, read from the descriptors of their creation, before READY. Whoever deletes
    them later can tell them from other files under their names.
    """
    made = {}
    closed, number = threading.Event(), 0
    signals = [getattr(signal, name) for name in ("SIGINT", "SIGTERM", "SIGHUP")
               if hasattr(signal, name)]

    def ignore_signals():
        for name in signals:
            signal.signal(name, signal.SIG_IGN)

    def interrupt(number, frame):
        ignore_signals()  # Finish the clean-up once it has begun.
        raise KeyboardInterrupt

    def wait():
        # A buffered read would hold a lock that Python needs when it exits after a signal.
        while os.read(0, 4096):
            pass
        closed.set()
    with new_file(errors) if errors else contextlib.nullcontext(subprocess.DEVNULL) as output:
        if errors:
            made["errors"] = [os.fstat(output.fileno()).st_dev,
                              os.fstat(output.fileno()).st_ino]
        controller = Controller(root, private, tools, output)
        # A closed terminal or a plain kill must clean up as well.
        for name in signals:
            signal.signal(name, interrupt)
        try:
            controller.write_files()
            if markers:  # For the owner's leak search. The file must be outside the stand.
                with new_file(markers) as listing:
                    made["markers"] = [os.fstat(listing.fileno()).st_dev,
                                       os.fstat(listing.fileno()).st_ino]
                    listing.write(json.dumps(controller.markers).encode())
            controller.start()
            threading.Thread(target=wait, daemon=True).start()
            if report:
                print("MADE " + json.dumps(made))
            print("READY", flush=True)
            while not closed.wait(1):
                if not controller.healthy():
                    raise SystemExit("The vault process ended early")
                number += 1
                controller.publish(number)
                controller.files.touch(common.HEARTBEAT)
        except KeyboardInterrupt:
            pass
        finally:
            try:
                ignore_signals()
            finally:
                failures, kept = controller.stop()
                # Only now, because a closed terminal makes printing fail.
                with contextlib.suppress(OSError):
                    for name in kept:
                        print(f"Left in place, not empty: {name}", file=sys.stderr)
                    for failure in failures:
                        print(f"Cleanup failed: {failure}", file=sys.stderr)
                    if any(root.iterdir()):
                        print("The stand directory is not empty, so it cannot be used again yet",
                              file=sys.stderr)
    if failures:
        raise SystemExit("The clean-up is incomplete")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--private", action="store_true",
                        help="close the stand directories to other accounts (POSIX only)")
    parser.add_argument("--tools", type=Path, help="signed macOS helpers from ci/macos-tools")
    parser.add_argument("--markers", type=Path,
                        help="write the marker values to this new file, readable by the owner")
    parser.add_argument("--errors", type=Path,
                        help="write the error output of the stand processes to this new file")
    parser.add_argument("--report-made", action="store_true",
                        help="print the volume and number of these two files before READY")
    parser.add_argument("--role", choices=("vault", "window"), help=argparse.SUPPRESS)
    parser.add_argument("--port", type=int, help=argparse.SUPPRESS)
    parser.add_argument("--pipe", help=argparse.SUPPRESS)
    parser.add_argument("--argument", help=argparse.SUPPRESS)
    options = parser.parse_args()
    if options.private and SYSTEM == "windows":
        parser.error("--private needs POSIX permissions")
    root = options.root.absolute()
    if options.role == "vault":
        vault(root, options.port, options.pipe, options.private)
    elif options.role == "window":
        window()
    else:
        control(root, options.private, options.tools, options.markers, options.errors,
                options.report_made)


if __name__ == "__main__":
    main()
