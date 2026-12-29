"""What the access probe has left in the registry and in Credential Manager of this account.

`leftovers.py NAME` with the name that the access probe gave them. The measurement copies this file
next to the package `access` and runs it as the owner, after the probe has cleaned up by itself.
"""
import sys
import winreg

from access import windows

NOTHING = "nothing left"


def main(name):
    found = []
    try:
        winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\" + name).Close()
        found.append("the registry key")
    except FileNotFoundError:
        pass
    try:
        windows.credential_read(name)
        found.append("the credential")
    except OSError as error:
        if error.winerror != 1168:  # ERROR_NOT_FOUND
            raise
    print("left: " + ", ".join(found) if found else NOTHING)


if __name__ == "__main__":
    main(sys.argv[1])
