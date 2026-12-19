use stencil_markdown::{Block, Math, Options};

use super::{DocxError, parse};

/// The Word-written-like fixture the document scenarios open: deflated
/// parts, styles, numbering, a table, a picture and a hyperlink.
const REPORT: &[u8] = include_bytes!("../../../../app/tern/goldens/fixtures/files/report.docx");

/// The `WordprocessingML` namespaces a body needs.
const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// CRC-32 (IEEE), as ZIP checks it.
fn crc32(bytes: &[u8]) -> u32 {
	let mut crc = !0u32;
	for &byte in bytes {
		crc ^= u32::from(byte);
		for _ in 0..8 {
			crc = if crc & 1 == 1 {
				(crc >> 1) ^ 0xedb8_8320
			} else {
				crc >> 1
			};
		}
	}
	!crc
}

/// A ZIP archive of `files`, stored.
fn zip(files: &[(&str, &str)]) -> Vec<u8> {
	let mut out = Vec::new();
	let mut central = Vec::new();
	for (name, data) in files {
		let offset = u32::try_from(out.len()).unwrap();
		let (crc, len) = (crc32(data.as_bytes()), u32::try_from(data.len()).unwrap());
		let name_len = u16::try_from(name.len()).unwrap();
		let mut head = Vec::new();
		head.extend(0x0403_4b50u32.to_le_bytes());
		head.extend([20, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
		head.extend(crc.to_le_bytes());
		head.extend(len.to_le_bytes());
		head.extend(len.to_le_bytes());
		head.extend(name_len.to_le_bytes());
		head.extend([0, 0]);
		out.extend(&head);
		out.extend(name.as_bytes());
		out.extend(data.as_bytes());
		central.extend(0x0201_4b50u32.to_le_bytes());
		central.extend([20, 0]);
		central.extend(&head[4..28]);
		central.extend([0; 12]);
		central.extend(offset.to_le_bytes());
		central.extend(name.as_bytes());
	}
	let (start, size) = (u32::try_from(out.len()).unwrap(), u32::try_from(central.len()).unwrap());
	let count = u16::try_from(files.len()).unwrap();
	out.extend(central);
	out.extend(0x0605_4b50u32.to_le_bytes());
	out.extend([0, 0, 0, 0]);
	out.extend(count.to_le_bytes());
	out.extend(count.to_le_bytes());
	out.extend(size.to_le_bytes());
	out.extend(start.to_le_bytes());
	out.extend([0, 0]);
	out
}

/// The Markdown of a document whose body is `body`, with `extra` parts
/// beside it (`word/…`).
fn markdown(body: &str, extra: &[(&str, &str)]) -> String {
	let document = format!("<w:document {NS}><w:body>{body}</w:body></w:document>");
	let mut files = vec![("word/document.xml", document.as_str())];
	files.extend_from_slice(extra);
	parse(&zip(&files)).expect("the document reads").markdown
}

#[test]
fn the_report_reads_as_markdown_with_its_picture() {
	let docx = parse(REPORT).expect("the report reads");
	assert_eq!(
		docx.markdown,
		"# Quarterly Report\n\nPrepared for the planning review, *Q3 2026*\n\n# Summary\n\n\
		 Revenue grew **18%** over the quarter, ahead of the ~~12%~~ plan. Details live in the \
		 [planning wiki](https://wiki.example.com/planning).\n\n## Highlights\n\n\
		 - Two new regions launched\n  - EMEA in July\n  - APAC in September\n\
		 - Churn fell to ***2.1%***\n\n## Next steps\n\n1. Hire two support engineers\n\
		 2. Ship the billing migration\n3. Review pricing in November\n\n## Results by region\n\n\
		 | **Region** | **Revenue** | **Growth** |\n| --- | --- | --- |\n| Americas | \\$4.2M | +15% |\n\
		 | EMEA | \\$2.8M | +22% |\n| APAC | \\$1.1M | +31% |\n\n\
		 ![Revenue by quarter](<word/media/image1.png>)\n\n\
		 > Growth this quarter came from every region at once.\n"
	);
	let picture = docx
		.media
		.get("word/media/image1.png")
		.expect("the picture");
	assert!(picture.starts_with(b"\x89PNG\r\n\x1a\n"));
	// What the renderer makes of it: the structure Word showed.
	let doc =
		stencil_markdown::parse(&docx.markdown, &Options { math: Math::Off, ..Options::default() });
	let kinds: Vec<&str> = doc
		.blocks
		.iter()
		.map(|block| match block {
			Block::Heading { .. } => "heading",
			Block::List { .. } => "list",
			Block::Table { .. } => "table",
			Block::Quote(_) => "quote",
			Block::Paragraph(_) => "paragraph",
			_ => "other",
		})
		.collect();
	assert_eq!(kinds, [
		"heading",
		"paragraph",
		"heading",
		"paragraph",
		"heading",
		"list",
		"heading",
		"list",
		"heading",
		"table",
		"paragraph",
		"quote",
	]);
}

#[test]
fn text_that_looks_like_markdown_stays_text() {
	let p = |text: &str| format!(r#"<w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p>"#);
	let body = [p("# not a heading"), p("1. not a list"), p("*stars* and _under_ [x](y) &lt;b&gt;")]
		.concat();
	let md = markdown(&body, &[]);
	let doc = stencil_markdown::parse(&md, &Options { math: Math::Off, ..Options::default() });
	assert_eq!(doc.blocks.len(), 3);
	assert!(doc.blocks.iter().all(|b| matches!(b, Block::Paragraph(_))), "{md}");
	assert_eq!(
		md,
		"\\# not a heading\n\n1\\. not a list\n\n\\*stars\\* and \\_under\\_ \\[x\\](y) \\<b\\>\n"
	);
}

#[test]
fn emphasis_changes_only_where_the_formatting_does() {
	let body = format!(
		"<w:p>{}{}{}{}</w:p>",
		r#"<w:r><w:rPr><w:b/></w:rPr><w:t xml:space="preserve">bold </w:t></w:r>"#,
		r"<w:r><w:rPr><w:b/><w:i/></w:rPr><w:t>both</w:t></w:r>",
		r#"<w:r><w:rPr><w:b w:val="0"/></w:rPr><w:t xml:space="preserve"> plain</w:t></w:r>"#,
		r"<w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r>",
	);
	assert_eq!(markdown(&body, &[]), "**bold *both*** plain\n");
}

#[test]
fn deletions_fields_and_breaks() {
	let body = concat!(
		"<w:p>",
		r#"<w:del><w:r><w:delText>gone</w:delText></w:r></w:del>"#,
		r#"<w:ins><w:r><w:t xml:space="preserve">added </w:t></w:r></w:ins>"#,
		r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#,
		r#"<w:r><w:instrText xml:space="preserve"> HYPERLINK "https://example.com/a b" </w:instrText></w:r>"#,
		r#"<w:r><w:fldChar w:fldCharType="separate"/></w:r>"#,
		r#"<w:r><w:t>site</w:t></w:r>"#,
		r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
		r#"<w:r><w:br/><w:t>- next line</w:t></w:r>"#,
		"</w:p>",
	);
	assert_eq!(markdown(body, &[]), "added [site](https://example.com/a%20b)\\\n\\- next line\n");
}

#[test]
fn merged_cells_keep_their_columns() {
	let tc = |props: &str, text: &str| {
		format!("<w:tc><w:tcPr>{props}</w:tcPr><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:tc>")
	};
	let body = format!(
		"<w:tbl><w:tr>{}{}</w:tr><w:tr>{}{}{}</w:tr><w:tr>{}{}{}</w:tr></w:tbl>",
		tc(r#"<w:gridSpan w:val="2"/>"#, "Name"),
		tc("", "Note | pipe"),
		tc(r#"<w:vMerge w:val="restart"/>"#, "A"),
		tc("", "1"),
		tc("", "x"),
		tc("<w:vMerge/>", "ignored"),
		tc("", "2"),
		tc("", "y"),
	);
	assert_eq!(
		markdown(&body, &[]),
		"| Name |  | Note \\| pipe |\n| --- | --- | --- |\n| A | 1 | x |\n|  | 2 | y |\n"
	);
}

#[test]
fn numbering_continues_across_an_interruption_and_styles_fall_back_to_ids() {
	let numbering = concat!(
		r#"<w:numbering xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">"#,
		r#"<w:abstractNum w:abstractNumId="7"><w:lvl w:ilvl="0"><w:start w:val="3"/>"#,
		r#"<w:numFmt w:val="lowerLetter"/></w:lvl></w:abstractNum>"#,
		r#"<w:num w:numId="4"><w:abstractNumId w:val="7"/></w:num></w:numbering>"#,
	);
	let item = |text: &str| {
		format!(
			r#"<w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="4"/></w:numPr></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#
		)
	};
	let body = [
		item("first"),
		item("second"),
		String::from(
			r#"<w:p><w:pPr><w:pStyle w:val="Heading3"/></w:pPr><w:r><w:t>Aside</w:t></w:r></w:p>"#,
		),
		item("third"),
	]
	.concat();
	let rels = concat!(
		r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
		r#"<Relationship Id="n" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
		"</Relationships>",
	);
	assert_eq!(
		markdown(
			&body,
			&[("word/numbering.xml", numbering), ("word/_rels/document.xml.rels", rels),]
		),
		"3. first\n4. second\n\n### Aside\n\n5. third\n"
	);
}

#[test]
fn what_is_no_word_document_says_so() {
	assert!(matches!(parse(b"plain text"), Err(DocxError::Package(_))));
	let other = zip(&[("readme.txt", "hello")]);
	assert!(matches!(parse(&other), Err(DocxError::NoDocument)));
	let broken = zip(&[("word/document.xml", "<w:document><w:body></w:document>")]);
	assert!(matches!(parse(&broken), Err(DocxError::Xml(_))));
}
