# Writes format_v1.txt from docs/format.md alone (sections 3, 4, 8, 12, 13), with
# the primitives of independent.py. Nothing here comes from the Rust code.
# Run from this folder; Argon2 in pure Python takes a few minutes.
import base64, hashlib, hmac, struct, sys, unicodedata
sys.path.insert(0, ".")
from independent import argon2id, blake3, hkdf, self_check, x25519, xchacha_seal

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
for purpose, ident in (("header", vault), ("segment-header", segment), ("segment", segment), ("inbox", vault)):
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

inbox_key = x25519(hkdf(mk, vault, info("inbox", vault)))
put("inbox.public", inbox_key)
body = b"FNVH" + le16(1) + b"\x01\x02" + vault + le64(1) + inbox_key + pw_slot + rc_slot
mac = hmac.new(hkdf(mk, vault, info("header", vault)), body, hashlib.sha256).digest()
put("header.covered", len(body))
put("header", body + mac)

# Segments (sections 4 and 13): two of them, chained, three transactions.
rng = Stream()
clock = 1767225600000  # 2026-01-01T00:00:00Z

def tick():
    global clock
    clock += 1000
    return clock - 1000

chain = blake3(b"fastnotes/v1/chain" + vault)
put("chain.0", chain)

def plain(kind, number, obj, generation, attachments, content):
    return (bytes([kind]) + le64(number) + obj + le64(generation) + le64(tick()) + b"\0"
            + le32(len(attachments)) + b"".join(attachments) + content)

def build(name, segment, previous, previous_len, transactions):
    global chain
    head = (b"FNSG" + le16(1) + b"\x01" + vault + segment + le64(1) + le32(0)
            + previous + le64(previous_len) + chain)
    head += hmac.new(hkdf(mk, vault, info("segment-header", segment)), head, hashlib.sha256).digest()
    put(f"{name}.header", head)
    data = bytearray(8192)
    data[0:len(head)] = head
    data[4096:4096 + len(head)] = head
    key = hkdf(mk, vault, info("segment", segment))
    seq = 0

    def record(body):
        nonlocal seq
        nonce = rng.take(24)
        length = le32(len(body) + 16)
        aad = head + b"FNR1" + length + le64(seq) + le64(len(data))
        put(f"{name}.record{seq}.aad", aad)
        ct, tag = xchacha_seal(key, nonce, body, aad)
        data.extend(b"FNR1" + length + le64(seq) + nonce + ct + tag)
        seq += 1
        return tag

    for number, records in transactions:
        tags = b"".join(record(plain(kind, number, obj, gen, att, content))
                        for kind, obj, gen, att, content in records)
        put(f"chain.{number}.input", chain + le64(number) + tags)
        chain = blake3(chain + le64(number) + tags)
        put(f"chain.{number}", chain)
        record(plain(3, number, bytes(16), 0, [], chain + le32(len(records))))
    put(f"{name}.file", bytes(data))
    return len(data)

one, two, note, other = b"\x5b" * 16, b"\x5c" * 16, b"\x11" * 16, b"\x22" * 16
end = build("first", one, bytes(16), 0, [
    (1, [(4, bytes(16), 0, [], b"checkpoint")]),
    (2, [(1, note, 1, [b"\x77" * 16], "first note 第一則".encode())])])
put("first.len", end)
build("second", two, one, end, [
    (3, [(1, other, 1, [], b"second note"), (2, note, 2, [], b"")])])

open("format_v1.txt", "w").write("\n".join(out) + "\n")
