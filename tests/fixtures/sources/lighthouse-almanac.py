import sys, zipfile
out = sys.argv[1]
def info(name, compress):
    i = zipfile.ZipInfo(name, date_time=(2026, 1, 1, 0, 0, 0))
    i.compress_type = zipfile.ZIP_DEFLATED if compress else zipfile.ZIP_STORED
    return i
files = {
"META-INF/container.xml": """<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>
""",
"OEBPS/content.opf": """<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">urn:uuid:5b0f7c2e-9a41-4d8e-b3c6-2f1e7a9d4c10</dc:identifier>
    <dc:title>The Lighthouse Almanac</dc:title>
    <dc:language>en</dc:language>
    <meta property="dcterms:modified">2026-01-01T00:00:00Z</meta>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="ch1" href="chapter-1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="chapter-2.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="ch1"/><itemref idref="ch2"/></spine>
</package>
""",
"OEBPS/nav.xhtml": """<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<head><title>Contents</title></head>
<body><nav epub:type="toc"><ol>
<li><a href="chapter-1.xhtml">Lamp Oil</a></li>
<li><a href="chapter-2.xhtml">Fog Signals</a></li>
</ol></nav></body></html>
""",
"OEBPS/chapter-1.xhtml": """<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Lamp Oil</title></head>
<body>
<h1>Lamp Oil</h1>
<p>Trim the wick before the <strong>evening gun</strong> and keep the reservoir <em>half full</em>.</p>
<ul><li>Whale oil, retired</li><li>Paraffin, preferred</li></ul>
</body></html>
""",
"OEBPS/chapter-2.xhtml": """<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>Fog Signals</title></head>
<body>
<h1>Fog Signals</h1>
<p>Two long blasts every ninety seconds until the bell buoy is sighted.</p>
</body></html>
""",
}
with zipfile.ZipFile(out, "w") as z:
    z.writestr(info("mimetype", False), "application/epub+zip")
    for name, body in files.items():
        z.writestr(info(name, True), body)
