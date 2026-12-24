# Writes format_v1.txt from docs/format.md alone (sections 3, 4, 12, 13), with
# the primitives of independent.py. Nothing here comes from the Rust code.
# Run from this folder; Argon2 in pure Python takes a few minutes.
import base64, hashlib, hmac, struct, sys, unicodedata
sys.path.insert(0, ".")
from independent import argon2id, blake3, hkdf, self_check, xchacha_seal

self_check()
out = []
def put(name, value):
    out.append(f"{name}={value.hex() if isinstance(value, bytes) else value}")

le16 = lambda v: struct.pack("<H", v)
le32 = lambda v: struct.pack("<I", v)
le64 = lambda v: struct.pack("<Q", v)

class Stream:
    """The fixed random stream: 0, 1, 2 ..."""
    n = 0
    def take(self, k):
        r = bytes((self.n + i) % 256 for i in range(k))
        self.n += k
        return r

mk, vault, segment = bytes(range(32)), b"\xa5" * 16, b"\x5b" * 16
password = "Cafe\u0301 測試用主密碼 123"
M, T, P = 65536, 3, 1

def info(purpose, ident):
    return b"fastnotes/v1/" + purpose.encode() + b"/" + ident

put("mk", mk)
put("vault", vault)
put("segment", segment)
put("password.typed", password.encode())
for purpose, ident in (("header", vault), ("segment-header", segment), ("segment", segment)):
    put(f"{purpose}.info", info(purpose, ident))
    put(f"{purpose}.key", hkdf(mk, vault, info(purpose, ident)))

rng = Stream()
salt, nonce = rng.take(16), rng.take(24)
params = le32(M) + le32(T) + le32(P) + salt
aad = vault + b"\x01" + params + le16(1) + le64(1)
kek = argon2id(unicodedata.normalize("NFC", password).encode(), salt, M, T, P)
ct, tag = xchacha_seal(kek, nonce, mk, aad)
put("password.kek", kek)
put("password.aad", aad)
put("password.wrapped", ct + tag)
pw_slot = b"\x01" + le64(1) + params + nonce + ct + tag

secret = rng.take(20)
check = int.from_bytes(blake3(b"fastnotes/v1/recovery-check" + secret)[:3], "big") >> 4
text = base64.b32encode(secret).decode()
text += "".join("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[(check >> s) & 31] for s in (15, 10, 5, 0))
put("recovery.secret", secret)
put("recovery.check", f"{check:05x}")
put("recovery.text", "-".join(text[i:i+4] for i in range(0, 36, 4)))
nonce = rng.take(24)
params = bytes(28)
aad = vault + b"\x02" + params + le16(1) + le64(1)
kek = hkdf(secret, vault, b"fastnotes/v1/recovery")
ct, tag = xchacha_seal(kek, nonce, mk, aad)
put("recovery.kek", kek)
put("recovery.aad", aad)
put("recovery.wrapped", ct + tag)
rc_slot = b"\x02" + le64(1) + params + nonce + ct + tag

body = b"FNVH" + le16(1) + b"\x01\x02" + vault + le64(1) + bytes(32) + pw_slot + rc_slot
mac = hmac.new(hkdf(mk, vault, info("header", vault)), body, hashlib.sha256).digest()
put("header.covered", len(body))
put("header", body + mac)

open("format_v1.txt", "w").write("\n".join(out) + "\n")
