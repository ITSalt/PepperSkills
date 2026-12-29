"""Argon2id, AES-256-CBC and ChaCha20 for synthetic fixtures. No KDBX parsing here.

On Linux these come from OpenSSL and libargon2 through ctypes. Elsewhere those
libraries have no fixed place, so the codec probe supplies the three
primitives from the crates that the library uses. The readers then share
primitives with the codec, not parsing.
"""
import ctypes as c
from os import environ
from pathlib import Path
from struct import pack
import subprocess

try:
    crypto = c.CDLL("libcrypto.so.3")
    argon = c.CDLL("libargon2.so.1")
except OSError:
    crypto = argon = None
else:
    ptr = c.c_void_p
    uint = c.c_uint32
    size = c.c_size_t
    argon.argon2id_hash_raw.argtypes = [uint, uint, uint, ptr, size, ptr, size, ptr, size]
    crypto.EVP_CIPHER_CTX_new.restype = ptr
    crypto.EVP_CIPHER_CTX_free.argtypes = [ptr]
    crypto.EVP_aes_256_cbc.restype = ptr
    crypto.EVP_chacha20.restype = ptr
    crypto.EVP_CipherInit_ex.argtypes = [ptr, ptr, ptr, ptr, ptr, c.c_int]
    crypto.EVP_CipherUpdate.argtypes = [ptr, ptr, ptr, ptr, c.c_int]
    crypto.EVP_CipherFinal_ex.argtypes = [ptr, ptr, ptr]

NATIVE = crypto is not None


def _probe(operation, *parts, data=b""):
    """Run one primitive in the probe. Keys travel on its input, never as arguments."""
    probe = environ.get("KDBX_PROBE", Path(__file__).resolve().parents[1] / "target/debug/pepper-vault-storage")
    frame = b"".join(pack("<I", len(part)) + part for part in parts)
    result = subprocess.run([probe, "primitive", operation], input=frame + data, capture_output=True)
    if result.returncode:
        raise ValueError("Argon2id" if operation == "derive" else "cipher")
    return result.stdout


def derive(password, salt, memory, iterations, lanes):
    if not NATIVE:
        return _probe("derive", password, salt, pack("<III", memory // 1024, iterations, lanes))
    result = c.create_string_buffer(32)
    if argon.argon2id_hash_raw(iterations, memory // 1024, lanes, password,
                               len(password), salt, len(salt), result, 32):
        raise ValueError("Argon2id")
    return result.raw


def cipher(data, key, iv, *, encrypt=False, stream=False):
    if len(key) != 32 or len(iv) != 16 or len(data) >= 2**31:
        raise ValueError("cipher input")
    if not NATIVE:
        return _probe("stream" if stream else "encrypt" if encrypt else "decrypt", key, iv, data=bytes(data))
    algorithm = crypto.EVP_chacha20 if stream else crypto.EVP_aes_256_cbc
    ctx = crypto.EVP_CIPHER_CTX_new()
    if not ctx:
        raise MemoryError
    try:
        output = c.create_string_buffer(len(data) + 16)
        count, tail = c.c_int(), c.c_int()
        if (crypto.EVP_CipherInit_ex(ctx, algorithm(), None, key, iv, encrypt) != 1
                or crypto.EVP_CipherUpdate(ctx, output, c.byref(count), data, len(data)) != 1
                or crypto.EVP_CipherFinal_ex(ctx, c.byref(output, count.value),
                                             c.byref(tail)) != 1):
            raise ValueError("cipher")
        return output[:count.value + tail.value]
    finally:
        crypto.EVP_CIPHER_CTX_free(ctx)
