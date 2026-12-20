"""Create a DOCX with footnotes stored in reverse reference order."""
from pathlib import Path
from zipfile import ZipFile, ZipInfo

fixtures = Path(__file__).resolve().parents[1]
word = 'http://schemas.openxmlformats.org/wordprocessingml/2006/main'
with ZipFile(fixtures / 'field-notes.docx') as source, ZipFile(fixtures / 'note-order.docx', 'w') as out:
    for name in source.namelist():
        xml = source.read(name).decode()
        if name == '[Content_Types].xml':
            xml = xml.replace('</Types>', '<Override PartName="/word/footnotes.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"/></Types>')
        if name == 'word/_rels/document.xml.rels':
            xml = xml.replace('</Relationships>', '<Relationship Id="notes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/></Relationships>')
        if name == 'word/document.xml':
            xml = f'''<w:document xmlns:w="{word}"><w:body><w:p>
              <w:r><w:t>Arrival</w:t><w:footnoteReference w:id="2"/></w:r>
              <w:r><w:t>Departure</w:t><w:footnoteReference w:id="1"/></w:r>
            </w:p></w:body></w:document>'''
        out.writestr(ZipInfo(name), xml)
    out.writestr(ZipInfo('word/footnotes.xml'), f'''<w:footnotes xmlns:w="{word}">
      <w:footnote w:id="1"><w:p><w:r><w:t>Evening</w:t></w:r></w:p></w:footnote>
      <w:footnote w:id="2"><w:p><w:r><w:t>Morning</w:t></w:r></w:p></w:footnote>
    </w:footnotes>''')
