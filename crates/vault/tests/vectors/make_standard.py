# Writes standard.txt from the published documents, so that no value is typed by
# hand. Standard library only; needs the network. Run from this folder.
import hashlib, json, re, urllib.request

def get(url):
    return urllib.request.urlopen(url).read().decode("utf-8")

def clean(text):
    # Drop the page headers and footers of the plain-text documents.
    return "\n".join(l for l in text.splitlines()
                     if not re.search(r"\[Page \d+\]|^RFC \d+|^Internet-Draft|\f", l))

def section(text, start, end):
    a = [m.start() for m in re.finditer("^" + re.escape(start), text, re.M)][-1]
    return text[a:text.index("\n" + end, a + 1)]

def field(block, name):
    out, on = "", False
    for line in block.splitlines():
        m = re.match(r"\s*" + re.escape(name) + r"\b\s*=?(.*)", line)
        if m:
            line, on = m.group(1), True
        elif not on or not line.strip():
            continue
        value = line.split("(")[0].strip().removeprefix("0x")
        if re.fullmatch(r"(?:[0-9a-f]{2} ?)+", value):
            out += value.replace(" ", "")
        elif not line.strip().startswith("("):
            break
    return out

out = []
def put(name, value):
    out.append(f"{name}={value}")

url = "https://www.rfc-editor.org/rfc/rfc9106.txt"
b = section(clean(get(url)), "5.3.  Argon2id Test Vectors", "6.  IANA")
out.append(f"# {url} section 5.3")
for n, k in [("argon2.password", "Password[32]"), ("argon2.salt", "Salt[16]"), ("argon2.secret", "Secret[8]"),
             ("argon2.data", "Associated data[12]"), ("argon2.tag", "Tag")]:
    k2 = re.escape(k)
    m = re.search(k2 + r":((?:\s+[0-9a-f]{2}(?![0-9a-z]))+)", b)
    put(n, "".join(m.group(1).split()))

url = "https://www.rfc-editor.org/rfc/rfc5869.txt"
t = clean(get(url))
out.append(f"# {url} appendix A.1 to A.3")
for i in (1, 2, 3):
    b = section(t, f"A.{i}.  Test Case {i}", f"A.{i+1}.")
    for n in ("IKM", "salt", "info", "OKM"):
        v = "" if re.search(n + r"\s*=\s*\(0 octets\)", b) else field(b, n)
        put(f"hkdf{i}.{n.lower()}", v)

url = "https://www.rfc-editor.org/rfc/rfc4231.txt"
t = clean(get(url))
out.append(f"# {url} sections 4.2 to 4.8; case 5 is truncated to 128 bits")
for i in range(1, 8):
    b = section(t, f"4.{i+1}.  Test Case {i}", f"4.{i+2}." if i < 7 else "5.  Security")
    put(f"hmac{i}.key", field(b, "Key"))
    put(f"hmac{i}.data", field(b, "Data"))
    put(f"hmac{i}.mac", field(b, "HMAC-SHA-256"))

out.append("# NIST example messages (FIPS 180); digests recomputed with Python hashlib")
for i, msg in enumerate([b"", b"abc", b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"]):
    put(f"sha{i}.message", msg.hex())
    put(f"sha{i}.digest", hashlib.sha256(msg).hexdigest())

url = "https://raw.githubusercontent.com/BLAKE3-team/BLAKE3/master/test_vectors/test_vectors.json"
out.append(f"# {url}, hash mode, first 32 bytes; input is 0,1,..,250 repeating")
for c in json.loads(get(url))["cases"]:
    if c["input_len"] in (0, 1, 64, 1024, 1025, 3073):
        put(f"blake3.{c['input_len']}", c["hash"][:64])

url = "https://www.ietf.org/archive/id/draft-irtf-cfrg-xchacha-03.txt"
b = section(clean(get(url)), "A.3.1.", "A.3.2.")
out.append(f"# {url} appendix A.3.1")
def block(name):
    part = b[b.index("\n   " + name + ":\n"):].split(":\n", 1)[1]
    out = ""
    for line in part.splitlines():
        if re.fullmatch(r"\s*[0-9a-f]+\s*", line):
            out += line.strip()
        elif line.strip() and out:
            break
    return out
put("xchacha.plaintext", block("Plaintext"))
put("xchacha.aad", block("AAD"))
put("xchacha.key", block("Key"))
put("xchacha.nonce", block("IV"))
put("xchacha.ciphertext", block("Ciphertext"))
put("xchacha.tag", block("Tag"))

url = "https://www.unicode.org/Public/UCD/latest/ucd/NormalizationTest.txt"
out.append(f"# {url}: source;NFC code points of selected lines")
want = {"1E0A", "212B", "2126", "FB01", "AC00", "1100 1161", "00C5", "2F800", "1E0A 0323"}
seen = set()
for line in get(url).splitlines():
    parts = line.split(";")
    if parts[0] in want and parts[0] not in seen:
        seen.add(parts[0])
        put(f"nfc.{len(seen)}", parts[0] + ";" + parts[1])
open("standard.txt", "w").write("\n".join(out) + "\n")
