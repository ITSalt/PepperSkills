"""Synthetic stand: a vault process, its controller and a test window.

Run `python -m access.stand NEW_DIRECTORY`. The controller prints READY, keeps the
stand alive and removes everything it registered when its standard input closes.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import threading
import time

from access import common
from access.common import SYSTEM

if SYSTEM == "windows":
    from access import windows as native
elif SYSTEM == "macos":
    from access import macos as native
else:
    native = None

PATHS = {"file": "vault/secret.bin", "program": "program", "component": "program/component.bin",
         "sync": "sync", "sync_file": "sync/note.bin", "socket": "vault/ipc.sock",
         "foreign": "outside/foreign.bin", "events": "events.bin"}
ENVIRONMENT = "PEPPER_STAND_MARKER"


def exit_with_controller():
    """Leave no orphan: the controller holds the other end of standard input."""
    def wait():
        sys.stdin.buffer.read()
        os._exit(0)
    threading.Thread(target=wait, daemon=True).start()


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


def vault(root, port, pipe, private):
    if SYSTEM == "windows":
        handle = native.pipe_create(pipe)
        serve = threading.Thread(target=native.pipe_serve, args=(handle, identity_reply))
    else:
        server = socket.socket(socket.AF_UNIX)
        server.bind(str(root / PATHS["socket"]))
        server.listen(4)
        serve = threading.Thread(target=serve_socket, args=(server,))
    if SYSTEM == "linux" and not private:
        # Yama lets siblings attach only after the target opts in. This one is unprotected.
        ctypes.CDLL(None).prctl(0x59616D61, ctypes.c_ulong(-1), 0, 0, 0)
    serve.start()
    exit_with_controller()
    report({"pid": os.getpid(), "elevated": common.elevated(), "reverse": {
        "vault-network": reach_network(port),
        "vault-foreign-file": reach_file(root / PATHS["foreign"])}})
    serve.join()


# The test window -----------------------------------------------------------------------

def window(root):
    def count():
        with (root / PATHS["events"]).open("ab") as events:
            events.write(b".")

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

def first_line(process, timeout=30):
    """Read the JSON readiness line without waiting forever for a stuck child."""
    lines = []
    reader = threading.Thread(target=lambda: lines.append(process.stdout.readline()), daemon=True)
    reader.start()
    reader.join(timeout)
    if not lines or not lines[0].strip():
        raise RuntimeError("no readiness report")
    return json.loads(lines[0])


class Controller:
    def __init__(self, root, private):
        self.root, self.private = root, private
        self.name = "PepperVaultStand-" + secrets.token_hex(8)
        self.markers = {field: common.new_marker() for field in
                        ("file", "arguments", "environment", "sync", "keystore", "clipboard",
                         "registry")}
        self.undo, self.children = [], []

    def spawn(self, *arguments, environment=None):
        command = [sys.executable, "-B", "-m", "access.stand", str(self.root), *arguments]
        process = subprocess.Popen(
            command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            cwd=Path(__file__).resolve().parents[1], env={**os.environ, **(environment or {})})
        self.children.append(process)
        return process

    def write_files(self):
        self.root.mkdir(exist_ok=True)
        if any(self.root.iterdir()):
            raise SystemExit("The stand needs a new or empty directory")
        for name in ("vault", "program", "sync", "outside"):
            (self.root / name).mkdir()
            if self.private:
                (self.root / name).chmod(0o755 if name == "program" else 0o700)
        for field, name in (("file", "file"), ("sync", "sync_file")):
            (self.root / PATHS[name]).write_text(self.markers[field])
        (self.root / PATHS["component"]).write_bytes(b"synthetic component\n")
        (self.root / PATHS["foreign"]).write_bytes(b"synthetic foreign file\n")
        (self.root / PATHS["events"]).write_bytes(b"")

    def start_vault(self):
        listener = socket.create_server(("127.0.0.1", 0))
        listener.settimeout(1)
        pipe = "\\\\.\\pipe\\" + self.name
        process = self.spawn("--role", "vault", "--port", str(listener.getsockname()[1]),
                             "--pipe", pipe, *(["--private"] if self.private else []),
                             "--argument", self.markers["arguments"],
                             environment={ENVIRONMENT: self.markers["environment"]})
        state = first_line(process)
        # The listener confirms the vault's own report from the receiving side.
        try:
            listener.accept()[0].close()
            accepted = True
        except TimeoutError:
            accepted = False
        listener.close()
        outcome, detail = state["reverse"]["vault-network"]
        if accepted != (outcome == common.GRANTED):
            state["reverse"]["vault-network"] = (
                common.INCONCLUSIVE, "the vault report and the stand listener disagree")
        return {**state, "pipe": pipe}

    def start_window(self):
        if SYSTEM == "linux":
            return {"unavailable": "Linux is not a target desktop"}
        try:
            state = first_line(self.spawn("--role", "window"))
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
            self.undo.append(lambda: native.credential_delete(self.name))
            stored = native.credential_read(self.name)
        elif SYSTEM == "macos":
            # A separate keychain leaves the login keychain and its items alone.
            keychain = str(self.root / "stand.keychain-db")
            password = secrets.token_hex(16)
            self.undo.append(lambda: native.security("delete-keychain", keychain))
            for arguments in (("create-keychain", "-p", password, keychain),
                              ("unlock-keychain", "-p", password, keychain),
                              ("add-generic-password", "-a", "synthetic", "-s", self.name,
                               "-w", marker, "-A", keychain)):
                if native.security(*arguments).returncode:
                    return {"unavailable": f"security {arguments[0]} failed"}
            if self.private:
                os.chmod(keychain, 0o600)
            stored = native.security("find-generic-password", "-s", self.name, "-w",
                                     keychain).stdout
        else:
            return {"unavailable": "no system key store on this platform"}
        if not common.shows(stored, common.digest(marker)):
            return {"unavailable": "the owner cannot read back the stand entry"}
        return {"name": self.name}

    def fill_clipboard(self):
        if native is None:
            return {"unavailable": "Linux is not a target desktop"}
        # Never displace what a person copied, and never read it to find out.
        if not native.clipboard_empty():
            if not common.hosted():
                return {"unavailable": "the clipboard holds other data, clear it and repeat"}
        native.clipboard_set(self.markers["clipboard"])
        sequence = native.clipboard_sequence()

        def clear():
            if native.clipboard_sequence() == sequence:
                native.clipboard_clear()
        self.undo.append(clear)
        return {"sequence": sequence}

    def fill_registry(self):
        if SYSTEM != "windows":
            return {"unavailable": "the registry exists only on Windows"}
        import winreg
        key = "Software\\" + self.name
        with winreg.CreateKey(winreg.HKEY_CURRENT_USER, key) as handle:
            winreg.SetValueEx(handle, "value", 0, winreg.REG_SZ, self.markers["registry"])
        self.undo.append(lambda: winreg.DeleteKey(winreg.HKEY_CURRENT_USER, key))
        return {"key": common.user_identity() + "\\" + key}

    def optional(self, fill):
        try:
            return fill()
        except (OSError, subprocess.SubprocessError) as error:
            return {"unavailable": f"{fill.__name__} failed: {type(error).__name__}"}

    def start(self):
        process = self.start_vault()
        manifest = {"paths": PATHS, "process": process, "owner": common.user_identity(),
                    "digests": {field: common.digest(value)
                                for field, value in self.markers.items()},
                    "window": self.optional(self.start_window),
                    "keystore": self.optional(self.fill_keystore),
                    "clipboard": self.optional(self.fill_clipboard),
                    "registry": self.optional(self.fill_registry)}
        (self.root / "stand.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
        (self.root / common.HEARTBEAT).write_bytes(b"")
        # The label comes last: a half-built stand is refused.
        (self.root / common.LABEL_NAME).write_bytes(common.LABEL)

    def healthy(self):
        # Children are not reaped before this fails, so their PIDs are never reused.
        return self.children[0].poll() is None

    def stop(self):
        for name in (common.LABEL_NAME, common.HEARTBEAT):
            (self.root / name).unlink(missing_ok=True)
        for child in self.children:
            child.stdin.close()
        for child in self.children:
            try:
                child.wait(10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
        for action in reversed(self.undo):
            try:
                action()
            except (OSError, subprocess.SubprocessError) as error:
                print(f"Cleanup failed: {type(error).__name__}", file=sys.stderr)


def control(root, private):
    controller = Controller(root, private)
    controller.write_files()  # Outside the cleanup: a refused directory is not ours.
    closed = threading.Event()

    def wait():
        sys.stdin.buffer.read()
        closed.set()
    try:
        controller.start()
        threading.Thread(target=wait, daemon=True).start()
        print("READY", flush=True)
        while not closed.wait(1):
            if not controller.healthy():
                raise SystemExit("The vault process ended early")
            os.utime(root / common.HEARTBEAT)
    except KeyboardInterrupt:
        pass
    finally:
        controller.stop()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--private", action="store_true",
                        help="close the stand directories to other accounts (POSIX only)")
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
        window(root)
    else:
        control(root, options.private)


if __name__ == "__main__":
    main()
