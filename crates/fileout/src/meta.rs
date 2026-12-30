//! IPTC / EXIF / XMP metadata builder and container injectors for TIFF, DNG, JPEG, and PNG.

/// User-editable image metadata embedded into exported files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Metadata {
    pub title: String,
    pub caption: String,
    pub creator: String,
    pub copyright: String,
    /// Comma-separated keywords.
    pub keywords: String,
    /// Film stock / emulsion note (stored in `photoshop:Source`).
    pub film_stock: String,
    /// Maker of the scanner or camera; written only together with `scanner_model`.
    pub scanner_make: String,
    /// Scanner or camera model.
    pub scanner_model: String,
}

impl Metadata {
    pub fn is_empty(&self) -> bool {
        self.title.trim().is_empty()
            && self.caption.trim().is_empty()
            && self.creator.trim().is_empty()
            && self.copyright.trim().is_empty()
            && self.keywords.trim().is_empty()
            && self.film_stock.trim().is_empty()
            && self.scanner_model.trim().is_empty()
    }

    /// Build a standards-compliant Adobe XMP RDF/XML packet (UTF-8).
    pub fn xmp_packet(&self) -> String {
        let mut s = String::from(
            "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
             <x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
             <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
             <rdf:Description rdf:about=\"\"\n\
              xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
              xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"\n\
              xmlns:tiff=\"http://ns.adobe.com/tiff/1.0/\"\n\
              xmlns:photoshop=\"http://ns.adobe.com/photoshop/1.0/\">\n\
              <xmp:CreatorTool>ScannerCraft</xmp:CreatorTool>\n",
        );
        if !self.scanner_model.trim().is_empty() {
            if !self.scanner_make.trim().is_empty() {
                s.push_str(&format!(
                    "  <tiff:Make>{}</tiff:Make>\n",
                    xml_escape(self.scanner_make.trim())
                ));
            }
            s.push_str(&format!(
                "  <tiff:Model>{}</tiff:Model>\n",
                xml_escape(self.scanner_model.trim())
            ));
        }
        if !self.title.trim().is_empty() {
            s.push_str(&format!(
                "  <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:title>\n",
                xml_escape(self.title.trim())
            ));
        }
        if !self.caption.trim().is_empty() {
            s.push_str(&format!(
                "  <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>\n",
                xml_escape(self.caption.trim())
            ));
        }
        if !self.creator.trim().is_empty() {
            s.push_str(&format!(
                "  <dc:creator><rdf:Seq><rdf:li>{}</rdf:li></rdf:Seq></dc:creator>\n",
                xml_escape(self.creator.trim())
            ));
        }
        if !self.copyright.trim().is_empty() {
            s.push_str(&format!(
                "  <dc:rights><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:rights>\n",
                xml_escape(self.copyright.trim())
            ));
        }
        let kws: Vec<&str> = self
            .keywords
            .split([',', ';'])
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .collect();
        if !kws.is_empty() {
            s.push_str("  <dc:subject><rdf:Bag>\n");
            for kw in kws {
                s.push_str(&format!("   <rdf:li>{}</rdf:li>\n", xml_escape(kw)));
            }
            s.push_str("  </rdf:Bag></dc:subject>\n");
        }
        if !self.film_stock.trim().is_empty() {
            s.push_str(&format!(
                "  <photoshop:Source>{}</photoshop:Source>\n",
                xml_escape(self.film_stock.trim())
            ));
        }
        s.push_str("</rdf:Description>\n</rdf:RDF>\n</x:xmpmeta>\n<?xpacket end=\"w\"?>");
        s
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Inject an XMP `APP1` segment right after JPEG `SOI` (`0xFF 0xD8`).
pub fn inject_jpeg_xmp(jpeg: Vec<u8>, xmp: &str) -> Vec<u8> {
    const HEADER: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
    if jpeg.len() < 2 || jpeg[0] != 0xFF || jpeg[1] != 0xD8 {
        return jpeg;
    }
    let payload_len = HEADER.len() + xmp.len();
    if payload_len + 2 > 65535 {
        return jpeg;
    }
    let mut out = Vec::with_capacity(jpeg.len() + payload_len + 4);
    out.extend_from_slice(&jpeg[..2]);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((payload_len + 2) as u16).to_be_bytes());
    out.extend_from_slice(HEADER);
    out.extend_from_slice(xmp.as_bytes());
    out.extend_from_slice(&jpeg[2..]);
    out
}

/// Inject an XMP `iTXt` chunk right after PNG `IHDR`.
pub fn inject_png_xmp(png: Vec<u8>, xmp: &str) -> Vec<u8> {
    const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    // Signature (8) + IHDR length(4) + type(4) + data(13) + crc(4) = 33
    if png.len() < 33 || &png[..8] != SIG || &png[12..16] != b"IHDR" {
        return png;
    }
    let ihdr_len = u32::from_be_bytes([png[8], png[9], png[10], png[11]]) as usize;
    let insert_at = 8 + 4 + 4 + ihdr_len + 4;
    if insert_at > png.len() {
        return png;
    }
    let mut data = Vec::with_capacity(22 + xmp.len());
    data.extend_from_slice(b"XML:com.adobe.xmp\0"); // keyword + NUL
    data.push(0); // uncompressed
    data.push(0); // compression method
    data.push(0); // empty language tag + NUL
    data.push(0); // empty translated keyword + NUL
    data.extend_from_slice(xmp.as_bytes());

    let mut chunk = Vec::with_capacity(12 + data.len());
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(b"iTXt");
    chunk.extend_from_slice(&data);
    let crc = crc32(&chunk[4..]);
    chunk.extend_from_slice(&crc.to_be_bytes());

    let mut out = Vec::with_capacity(png.len() + chunk.len());
    out.extend_from_slice(&png[..insert_at]);
    out.extend_from_slice(&chunk);
    out.extend_from_slice(&png[insert_at..]);
    out
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xmp_packet_escapes_and_includes_fields() {
        let m = Metadata {
            title: "Sunset & Dunes".into(),
            caption: "Shot on 6x6".into(),
            creator: "Jane Doe".into(),
            copyright: "2026 Jane Doe".into(),
            keywords: "film, medium format; desert".into(),
            film_stock: "Kodak Portra 400".into(),
            scanner_make: "Epson".into(),
            scanner_model: "GT-X980".into(),
        };
        let xmp = m.xmp_packet();
        assert!(xmp.contains("Sunset &amp; Dunes"));
        assert!(xmp.contains("<rdf:li>Jane Doe</rdf:li>"));
        assert!(xmp.contains("<rdf:li>medium format</rdf:li>"));
        assert!(xmp.contains("<photoshop:Source>Kodak Portra 400</photoshop:Source>"));
        assert!(xmp.contains("<tiff:Make>Epson</tiff:Make>"));
        // a model of unknown make names no maker, and no model leaves both out
        let mut other = m.clone();
        other.scanner_make.clear();
        assert!(!other.xmp_packet().contains("tiff:Make"));
        assert!(
            other
                .xmp_packet()
                .contains("<tiff:Model>GT-X980</tiff:Model>")
        );
        other.scanner_model.clear();
        assert!(!other.xmp_packet().contains("tiff:M"));
    }

    #[test]
    fn jpeg_and_png_xmp_injection_preserve_valid_headers() {
        let xmp = Metadata {
            title: "Test".into(),
            ..Default::default()
        }
        .xmp_packet();
        let jpg = inject_jpeg_xmp(vec![0xFF, 0xD8, 0xFF, 0xD9], &xmp);
        assert_eq!(&jpg[..4], &[0xFF, 0xD8, 0xFF, 0xE1]);
        assert!(
            jpg.windows(29)
                .any(|w| w == b"http://ns.adobe.com/xap/1.0/\0")
        );

        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&[0u8; 13]);
        png.extend_from_slice(&[0u8; 4]);
        let png_out = inject_png_xmp(png, &xmp);
        assert!(png_out.windows(4).any(|w| w == b"iTXt"));
        assert!(png_out.windows(17).any(|w| w == b"XML:com.adobe.xmp"));
    }
}
