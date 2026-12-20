"""Build the small ODT span and footnote fixture with the standard library."""
from pathlib import Path
from zipfile import ZipFile, ZipInfo

mime = 'application/vnd.oasis.opendocument.text'
with ZipFile(Path(__file__).resolve().parents[1] / 'watch-log.odt', 'w') as archive:
    archive.writestr(ZipInfo('mimetype'), mime)
    archive.writestr(ZipInfo('META-INF/manifest.xml'), f'''<manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0">
      <manifest:file-entry manifest:full-path="/" manifest:media-type="{mime}"/>
      <manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/>
    </manifest:manifest>''')
    archive.writestr(ZipInfo('content.xml'), '''<office:document-content
      xmlns:office="urn:oasis:names:tc:opendocument:xmlns:office:1.0"
      xmlns:table="urn:oasis:names:tc:opendocument:xmlns:table:1.0"
      xmlns:text="urn:oasis:names:tc:opendocument:xmlns:text:1.0">
    <office:body><office:text>
      <table:table table:name="Log">
        <table:table-column table:number-columns-repeated="2"/>
        <table:table-header-rows><table:table-row>
          <table:table-cell table:number-columns-spanned="2"><text:p>Watch log</text:p></table:table-cell>
          <table:covered-table-cell/>
        </table:table-row></table:table-header-rows>
        <table:table-row>
          <table:table-cell table:number-rows-spanned="2"><text:p>North</text:p></table:table-cell>
          <table:table-cell><text:p>Dawn</text:p></table:table-cell>
        </table:table-row>
        <table:table-row>
          <table:covered-table-cell/>
          <table:table-cell><text:p>Dusk</text:p></table:table-cell>
        </table:table-row>
      </table:table>
      <text:p>Recorded times<text:note text:id="n1" text:note-class="footnote">
        <text:note-citation>1</text:note-citation><text:note-body><text:p>Local time</text:p></text:note-body>
      </text:note></text:p>
    </office:text></office:body></office:document-content>''')
