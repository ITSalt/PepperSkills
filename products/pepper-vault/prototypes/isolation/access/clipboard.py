"""Clipboard rules for Windows, where a program can hold the clipboard while it works.

Every decision and the action that depends on it happen under one hold, so nothing
can be copied in between. The stand recognizes its own content by a private format
with a token. Any other program empties the clipboard first, which removes the token.
Foreign content is never read, not even to identify it.

`api` offers held(), formats(), empty(), store(kind, data), load(kind) and sequence().
Each raises OSError when the system call behind it fails. Nothing here writes or clears
after such a failure, because an unanswered question about the content has no answer.
"""
from access import common


def owned(api, token):
    return api.load("token") == token.encode()


def put(api, text, token, replace):
    """Store the text and return the sequence number that belongs to it."""
    with api.held():
        if api.formats() and not replace:
            raise common.Unavailable("the clipboard holds other data, clear it and repeat")
        api.empty()
        api.store("token", token.encode())  # First, so that a partial write can be undone.
        api.store("text", text.encode("utf-16-le") + b"\0\0")
    # Windows may still advance the number while it releases the clipboard. Take it under a
    # new hold, and only if the content is still ours.
    with api.held():
        if not owned(api, token):
            raise common.Unavailable("the clipboard changed right after the stand wrote to it")
        return api.sequence()


def clear(api, token):
    """Empty the clipboard only while it still holds the stand's own content."""
    with api.held():
        if owned(api, token):
            api.empty()


def read(api, sequence):
    """Return the text, or None without reading when the content is no longer the stand's."""
    with api.held():
        if api.sequence() != sequence:
            return None
        return (api.load("text") or b"").decode("utf-16-le", errors="replace")
