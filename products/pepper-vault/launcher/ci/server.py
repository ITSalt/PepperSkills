"""An HTTPS server for the tests of `call`: server.py CERTIFICATE KEY LOG.

Prints its port. Notes every connection and every request, byte for byte.
"""
import socket
import ssl
import sys
import threading
import time

certificate, key, log = sys.argv[1:]
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(certificate, key)


def note(line):
    with open(log, "ab") as file:
        file.write(line)


def head(status, *lines):
    return "\r\n".join([f"HTTP/1.1 {status} X", *lines, "Connection: close", "", ""]).encode()


def serve(raw):
    note(b"CONNECTION\n")
    with context.wrap_socket(raw, server_side=True) as client:
        request = b""
        while not request.endswith(b"\r\n\r\n"):
            part = client.recv(65536)
            if not part:
                return
            request += part
        note(request)
        path = request.split()[1].decode()
        if path == "/silent":
            time.sleep(60)
        elif path == "/broken":
            return
        elif path.startswith("/cut/"):
            # More is promised than comes.
            client.sendall(head(path[5:], "Content-Length: 100") + b"a part")
        elif path.startswith("/stall/"):
            # The rest never comes, and the connection stays open.
            client.sendall(head(path[7:], "Content-Length: 100") + b"a")
            time.sleep(60)
        elif path.startswith("/early/"):
            # Not the answer yet, and there is none.
            client.sendall(f"HTTP/1.1 {path[7:]} X\r\n\r\n".encode())
        elif path == "/slow":
            time.sleep(2)
            client.sendall(head(200, "Content-Length: 0"))
        elif path == "/endless":
            client.sendall(head(200))
            while True:
                client.sendall(bytes(1 << 20))
                time.sleep(0.005)
        elif path == "/redirect":
            client.sendall(head(302, f"Location: https://localhost:{port}/200", "Content-Length: 0"))
        else:
            # What the server says goes nowhere, so it may say the key.
            client.sendall(head(path[1:], f"Content-Length: {len(request)}") + request)


def attempt(raw):
    try:
        serve(raw)
    except OSError:
        pass


door = socket.create_server(("127.0.0.1", 0))
port = door.getsockname()[1]
print(port, flush=True)
while True:
    threading.Thread(target=attempt, args=[door.accept()[0]], daemon=True).start()
