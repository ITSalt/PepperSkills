"""Linux bindings for synthetic fixtures only. No KDBX parsing here."""
import ctypes as c

crypto = c.CDLL("libcrypto.so.3")
argon = c.CDLL("libargon2.so.1")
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


def derive(password, salt, memory, iterations, lanes):
    result = c.create_string_buffer(32)
    if argon.argon2id_hash_raw(iterations, memory // 1024, lanes, password,
                               len(password), salt, len(salt), result, 32):
        raise ValueError("Argon2id")
    return result.raw


def cipher(data, key, iv, *, encrypt=False, stream=False):
    if len(key) != 32 or len(iv) != 16 or len(data) >= 2**31:
        raise ValueError("cipher input")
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
