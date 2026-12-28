# A second implementation of the primitives the format uses, standard library
# only, written from their specifications (RFC 8439, draft-irtf-cfrg-xchacha-03,
# RFC 9106, the BLAKE3 paper). Slow and not constant time: for vectors only.
# It checks itself against standard.txt before anything uses it.
import hashlib, hmac, struct

M32, M64 = 0xFFFFFFFF, 0xFFFFFFFFFFFFFFFF

def hkdf(ikm, salt, info, n=32):
    prk = hmac.new(salt, ikm, hashlib.sha256).digest()
    out, t, i = b"", b"", 1
    while len(out) < n:
        t = hmac.new(prk, t + info + bytes([i]), hashlib.sha256).digest()
        out, i = out + t, i + 1
    return out[:n]

def _rot(v, n):
    return ((v << n) | (v >> (32 - n))) & M32

def _rounds(s):
    for _ in range(10):
        for a, b, c, d in ((0,4,8,12),(1,5,9,13),(2,6,10,14),(3,7,11,15),(0,5,10,15),(1,6,11,12),(2,7,8,13),(3,4,9,14)):
            s[a] = (s[a] + s[b]) & M32; s[d] = _rot(s[d] ^ s[a], 16)
            s[c] = (s[c] + s[d]) & M32; s[b] = _rot(s[b] ^ s[c], 12)
            s[a] = (s[a] + s[b]) & M32; s[d] = _rot(s[d] ^ s[a], 8)
            s[c] = (s[c] + s[d]) & M32; s[b] = _rot(s[b] ^ s[c], 7)
    return s

_C = list(struct.unpack("<4I", b"expand 32-byte k"))

def _chacha_block(key, counter, nonce12):
    s = _C + list(struct.unpack("<8I", key)) + [counter] + list(struct.unpack("<3I", nonce12))
    w = _rounds(list(s))
    return struct.pack("<16I", *[(a + b) & M32 for a, b in zip(w, s)])

def xchacha_seal(key, nonce24, plain, aad):
    w = _rounds(_C + list(struct.unpack("<8I", key)) + list(struct.unpack("<4I", nonce24[:16])))
    sub = struct.pack("<8I", *(w[:4] + w[12:]))
    n = b"\0" * 4 + nonce24[16:]
    body = bytearray()
    for i in range(0, len(plain), 64):
        ks = _chacha_block(sub, 1 + i // 64, n)
        body += bytes(a ^ b for a, b in zip(plain[i:i+64], ks))
    otk = _chacha_block(sub, 0, n)[:32]
    r = int.from_bytes(otk[:16], "little") & 0x0ffffffc0ffffffc0ffffffc0fffffff
    pad = lambda x: x + b"\0" * (-len(x) % 16)
    msg = pad(aad) + pad(bytes(body)) + struct.pack("<QQ", len(aad), len(body))
    acc = 0
    for i in range(0, len(msg), 16):
        acc = (acc + int.from_bytes(msg[i:i+16] + b"\1", "little")) * r % ((1 << 130) - 5)
    tag = ((acc + int.from_bytes(otk[16:], "little")) & ((1 << 128) - 1)).to_bytes(16, "little")
    return bytes(body), tag

_IV = [0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19]
_PERM = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8]

def blake3(data):
    """One chunk only (up to 1024 bytes), which is all the vectors need."""
    assert len(data) <= 1024
    blocks = [data[i:i+64] for i in range(0, len(data), 64)] or [b""]
    cv = _IV[:]
    for n, blk in enumerate(blocks):
        flags = (1 if n == 0 else 0) | (2 | 8 if n == len(blocks) - 1 else 0)
        m = list(struct.unpack("<16I", blk.ljust(64, b"\0")))
        s = cv + _IV[:4] + [0, 0, len(blk), flags]
        for _ in range(7):
            for i, (a, b, c, d) in enumerate(((0,4,8,12),(1,5,9,13),(2,6,10,14),(3,7,11,15),(0,5,10,15),(1,6,11,12),(2,7,8,13),(3,4,9,14))):
                s[a] = (s[a] + s[b] + m[2*i]) & M32; s[d] = _rot(s[d] ^ s[a], 16)
                s[c] = (s[c] + s[d]) & M32; s[b] = _rot(s[b] ^ s[c], 20)
                s[a] = (s[a] + s[b] + m[2*i+1]) & M32; s[d] = _rot(s[d] ^ s[a], 24)
                s[c] = (s[c] + s[d]) & M32; s[b] = _rot(s[b] ^ s[c], 25)
            m = [m[p] for p in _PERM]
        cv = [s[i] ^ s[i+8] for i in range(8)]
    return struct.pack("<8I", *cv)

def _long_hash(data, n):
    first = struct.pack("<I", n) + data
    if n <= 64:
        return hashlib.blake2b(first, digest_size=n).digest()
    v = hashlib.blake2b(first).digest()
    out = v[:32]
    while n - len(out) > 64:
        v = hashlib.blake2b(v).digest()
        out += v[:32]
    return out + hashlib.blake2b(v, digest_size=n - len(out)).digest()

def _g(v, a, b, c, d):
    va, vb, vc, vd = v[a], v[b], v[c], v[d]
    va = (va + vb + 2 * (va & M32) * (vb & M32)) & M64
    x = vd ^ va; vd = (x >> 32) | ((x << 32) & M64)
    vc = (vc + vd + 2 * (vc & M32) * (vd & M32)) & M64
    x = vb ^ vc; vb = (x >> 24) | ((x << 40) & M64)
    va = (va + vb + 2 * (va & M32) * (vb & M32)) & M64
    x = vd ^ va; vd = (x >> 16) | ((x << 48) & M64)
    vc = (vc + vd + 2 * (vc & M32) * (vd & M32)) & M64
    x = vb ^ vc; vb = (x >> 63) | ((x << 1) & M64)
    v[a], v[b], v[c], v[d] = va, vb, vc, vd

_P = ((0,4,8,12),(1,5,9,13),(2,6,10,14),(3,7,11,15),(0,5,10,15),(1,6,11,12),(2,7,8,13),(3,4,9,14))
_ROWS = [list(range(i, i + 16)) for i in range(0, 128, 16)]
_COLS = [[i + 16 * k + j for k in range(8) for j in (0, 1)] for i in range(0, 16, 2)]

def _compress(x, y):
    r = [a ^ b for a, b in zip(x, y)]
    q = r[:]
    for group in _ROWS + _COLS:
        v = [q[i] for i in group]
        for a, b, c, d in _P:
            _g(v, a, b, c, d)
        for i, w in zip(group, v):
            q[i] = w
    return [a ^ b for a, b in zip(q, r)]

def argon2id(password, salt, m_kib, t, p=1, n=32, secret=b"", data=b""):
    le = lambda i: struct.pack("<I", i)
    h0 = hashlib.blake2b(b"".join([le(p), le(n), le(m_kib), le(t), le(0x13), le(2),
        le(len(password)), password, le(len(salt)), salt, le(len(secret)), secret, le(len(data)), data])).digest()
    m = 4 * p * (m_kib // (4 * p))
    q, seg = m // p, m // p // 4
    blocks = [[None] * q for _ in range(p)]
    words = lambda b: list(struct.unpack("<128Q", b))
    for l in range(p):
        for i in (0, 1):
            blocks[l][i] = words(_long_hash(h0 + le(i) + le(l), 1024))
    zero = [0] * 128
    for r in range(t):
        for s in range(4):
            for l in range(p):
                independent = r == 0 and s < 2
                addresses, counter = None, 0
                def next_addresses():
                    nonlocal counter
                    counter += 1
                    z = [r, l, s, m, t, 2, counter] + [0] * 121
                    return _compress(zero, _compress(zero, z))
                start = 2 if r == 0 and s == 0 else 0
                if independent and start:
                    addresses = next_addresses()
                for i in range(start, seg):
                    j = s * seg + i
                    prev = blocks[l][(j - 1) % q]
                    if independent:
                        if i % 128 == 0:
                            addresses = next_addresses()
                        rand = addresses[i % 128]
                    else:
                        rand = prev[0]
                    j1, j2 = rand & M32, rand >> 32
                    ref_lane = l if r == 0 and s == 0 else j2 % p
                    same = ref_lane == l
                    if r == 0:
                        area = i - 1 if s == 0 else (s * seg + i - 1 if same else s * seg - (i == 0))
                        first = 0
                    else:
                        area = q - seg + i - 1 if same else q - seg - (i == 0)
                        first = 0 if s == 3 else (s + 1) * seg
                    x = (j1 * j1) >> 32
                    ref = (first + area - 1 - ((area * x) >> 32)) % q
                    new = _compress(prev, blocks[ref_lane][ref])
                    if r:
                        new = [a ^ b for a, b in zip(new, blocks[l][j])]
                    blocks[l][j] = new
    last = blocks[0][q - 1]
    for l in range(1, p):
        last = [a ^ b for a, b in zip(last, blocks[l][q - 1])]
    return _long_hash(struct.pack("<128Q", *last), n)

def x25519(k, u=9):
    """RFC 7748, section 5."""
    p = 2 ** 255 - 19
    k = int.from_bytes(k, "little") & ~7 & (2 ** 255 - 1) | 2 ** 254
    x2, z2, x3, z3, swap = 1, 0, u, 1, 0
    for t in range(254, -1, -1):
        bit = k >> t & 1
        if swap ^ bit:
            x2, z2, x3, z3 = x3, z3, x2, z2
        swap = bit
        a, b, c, d = x2 + z2, x2 - z2, x3 + z3, x3 - z3
        da, cb, aa, bb = d * a, c * b, a * a, b * b
        x3, z3 = (da + cb) ** 2 % p, u * (da - cb) ** 2 % p
        e = aa - bb
        x2, z2 = aa * bb % p, e * (aa + 121665 * e) % p
    if swap:
        x2, z2 = x3, z3
    return (x2 * pow(z2, p - 2, p) % p).to_bytes(32, "little")

def self_check():
    v = {}
    for line in open("standard.txt"):
        if not line.startswith("#"):
            k, _, x = line.strip().partition("=")
            v[k] = x
    h = lambda k: bytes.fromhex(v[k])
    for i in (1, 2, 3):
        assert hkdf(h(f"hkdf{i}.ikm"), h(f"hkdf{i}.salt"), h(f"hkdf{i}.info"), len(h(f"hkdf{i}.okm"))) == h(f"hkdf{i}.okm")
    assert xchacha_seal(h("xchacha.key"), h("xchacha.nonce"), h("xchacha.plaintext"), h("xchacha.aad")) == (h("xchacha.ciphertext"), h("xchacha.tag"))
    for n in (0, 1, 64, 1024):
        assert blake3(bytes(i % 251 for i in range(n))) == h(f"blake3.{n}"), n
    assert argon2id(h("argon2.password"), h("argon2.salt"), 32, 3, 4, 32, h("argon2.secret"), h("argon2.data")) == h("argon2.tag")
    # RFC 7748, section 5.2, after one iteration.
    once = "422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079"
    assert x25519(bytes([9]) + bytes(31)).hex() == once
