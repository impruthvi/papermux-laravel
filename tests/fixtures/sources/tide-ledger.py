"""Render the synthetic Tide Ledger HTML body using only standard PDF fonts."""

import os
import sys
from pathlib import Path
from xml.etree import ElementTree

from reportlab.pdfgen.canvas import Canvas


def render():
    html = Path(__file__).with_suffix(".html").read_text(encoding="utf-8")
    body = ElementTree.fromstring(html[html.index("<body>") : html.index("</html>")])
    title, paragraph, heading, crew, table, closing = body
    regular, bold, italic = "Times-Roman", "Times-Bold", "Times-Italic"
    page = Canvas(
        None, pagesize=(612, 792), initialFontName=regular,
        invariant=True, pageCompression=False,
    )
    page.setTitle(title.text)
    page.setFont(bold, 24)
    page.drawString(57, 729, title.text)

    sentence = page.beginText(57, 707)
    sentence.setFont(regular, 12)
    sentence.textOut(paragraph.text)
    for span in paragraph:
        sentence.setFont({"b": bold, "i": italic}[span.tag], 12)
        sentence.textOut(span.text)
        sentence.setFont(regular, 12)
        sentence.textOut(span.tail)
    page.drawText(sentence)

    page.setFont(bold, 18)
    page.drawString(57, 668, heading.text)
    page.setFont(regular, 12)
    for index, member in enumerate(crew):
        page.drawString(78, 647 - index * 16, f"•   {member.text}")

    page.setLineWidth(0.5)
    page.grid([57, 137, 197], [612, 592, 572, 552])
    for index, row in enumerate(table):
        page.setFont(bold if index == 0 else regular, 12)
        for left, cell in zip((63, 143), row, strict=True):
            page.drawString(left, 598 - index * 20, cell.text)

    page.setFont(regular, 12)
    page.drawString(57, 530, closing.text)
    return page.getpdfdata()


if __name__ == "__main__":
    os.environ.pop("SOURCE_DATE_EPOCH", None)
    pdf = render()
    if b"/FontFile" in pdf:
        raise ValueError("Unexpected embedded font in Tide Ledger")
    Path(sys.argv[1]).write_bytes(pdf)
