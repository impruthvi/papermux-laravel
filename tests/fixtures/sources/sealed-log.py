"""Writes sealed-log.pdf: one text page that needs a password to open.

Usage: python3 sealed-log.py OUTPUT

Uses only the standard library. The PDF standard security handler, revision 2
(40-bit RC4), is obsolete and chosen because it is short to write. The
passwords below are part of this synthetic fixture and protect nothing.
"""

import hashlib
import struct
import sys

USER, OWNER = b"tern", b"gannet"
PADDING = bytes.fromhex(
    "28BF4E5E4E758A4164004E56FFFA01082E2E00B6D0683E802F0CA9FE6453697A"
)
FILE_ID = hashlib.md5(b"papermux sealed-log").digest()
PERMISSIONS = -4
TEXT = b"BT /F1 12 Tf 72 700 Td (Sealed cormorant log) Tj ET"


def rc4(key, data):
    state = list(range(256))
    j = 0
    for i in range(256):
        j = (j + state[i] + key[i % len(key)]) % 256
        state[i], state[j] = state[j], state[i]
    out = bytearray()
    i = j = 0
    for byte in data:
        i = (i + 1) % 256
        j = (j + state[i]) % 256
        state[i], state[j] = state[j], state[i]
        out.append(byte ^ state[(state[i] + state[j]) % 256])
    return bytes(out)


def pad(password):
    return (password + PADDING)[:32]


owner_entry = rc4(hashlib.md5(pad(OWNER)).digest()[:5], pad(USER))
file_key = hashlib.md5(
    pad(USER) + owner_entry + struct.pack("<i", PERMISSIONS) + FILE_ID
).digest()[:5]
user_entry = rc4(file_key, PADDING)


def encrypt(number, data):
    key = file_key + struct.pack("<I", number)[:3] + b"\0\0"
    return rc4(hashlib.md5(key).digest()[:10], data)


content = encrypt(4, TEXT)
objects = [
    b"<< /Type /Catalog /Pages 2 0 R >>",
    b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R"
    b" /Resources << /Font << /F1 5 0 R >> >> >>",
    b"<< /Length %d >>\nstream\n%b\nendstream" % (len(content), content),
    b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    b"<< /Filter /Standard /V 1 /R 2 /O <%b> /U <%b> /P %d >>"
    % (owner_entry.hex().encode(), user_entry.hex().encode(), PERMISSIONS),
]
pdf = bytearray(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")
offsets = []
for number, body in enumerate(objects, 1):
    offsets.append(len(pdf))
    pdf += b"%d 0 obj\n%b\nendobj\n" % (number, body)
start = len(pdf)
pdf += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
for offset in offsets:
    pdf += b"%010d 00000 n \n" % offset
identifier = FILE_ID.hex().encode()
pdf += (
    b"trailer\n<< /Size %d /Root 1 0 R /Encrypt 6 0 R /ID [<%b> <%b>] >>\n"
    b"startxref\n%d\n%%%%EOF\n"
    % (len(objects) + 1, identifier, identifier, start)
)
with open(sys.argv[1], "wb") as output:
    output.write(pdf)
