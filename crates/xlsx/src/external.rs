//! Inspect external workbook relationships without running VBA or loading linked files.
use crate::{IoError, package::Package, read::find_rel};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalWorkbookLink {
    pub index: usize,
    pub target: String,
    pub sheets: Vec<String>,
    pub part: String,
}

/// Read the externalReferences order, corresponding relationship and external
/// target. This is an inspection-only operation: source package bytes are unchanged.
pub fn inspect_external_links(bytes: &[u8]) -> Result<Vec<ExternalWorkbookLink>, IoError> {
    let mut pkg = Package::open(bytes)?;
    let root_rels = pkg.rels("")?;
    let workbook_part = find_rel(&root_rels, "officeDocument")
        .map(|r| r.target.clone())
        .unwrap_or_else(|| "xl/workbook.xml".to_string());
    let workbook = pkg.read_xml(&workbook_part)?
        .ok_or_else(|| IoError::Format("missing Excel workbook part".into()))?;
    let wb_rels = pkg.rels(&workbook_part)?;
    let mut result = Vec::new();
    let Some(refs) = workbook.child("externalReferences") else {
        return Ok(result);
    };
    for (number, entry) in refs.kids("externalReference").enumerate() {
        let index = number + 1;
        let id = entry.attr("id").ok_or_else(|| IoError::Format(format!("external reference {index} has no relationship id")))?;
        let wb_rel = wb_rels.iter().find(|r| r.id == id && r.kind == "externalLink")
            .ok_or_else(|| IoError::Format(format!("external reference {index} has no link relationship")))?;
        let part = wb_rel.target.clone();
        let link = pkg.read_xml(&part)?.ok_or_else(|| IoError::Format(format!("missing {part}")))?;
        let book = link.child("externalBook").ok_or_else(|| IoError::Format(format!("{part} is not an Excel workbook link")))?;
        let sheets = book.child("sheetNames")
            .map(|names| names.kids("sheetName").filter_map(|n| n.attr("val").map(str::to_string)).collect())
            .unwrap_or_default();
        let link_rels = pkg.rels(&part)?;
        let reference_id = book.attr("id");
        let target = link_rels.iter()
            .find(|r| r.kind == "externalLinkPath" && reference_id.is_none_or(|id| id == r.id))
            .map(|r| r.target.clone())
            .ok_or_else(|| IoError::Format(format!("{part} has no external target")))?;
        result.push(ExternalWorkbookLink { index, target, sheets, part });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    #[test]
    fn reads_external_target_and_sheet_names_without_mutating_source() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::<u8>::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in [
            ("xl/workbook.xml", r#"<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><externalReferences><externalReference r:id="rId7"/></externalReferences></workbook>"#),
            ("xl/_rels/workbook.xml.rels", r#"<Relationships><Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLink" Target="externalLinks/externalLink1.xml"/></Relationships>"#),
            ("xl/externalLinks/externalLink1.xml", r#"<externalLink xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><externalBook r:id="rId1"><sheetNames><sheetName val="Leases"/><sheetName val="Owners"/></sheetNames></externalBook></externalLink>"#),
            ("xl/externalLinks/_rels/externalLink1.xml.rels", r#"<Relationships><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/externalLinkPath" Target="../other.xlsx" TargetMode="External"/></Relationships>"#),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        }
        let original = zip.finish().unwrap().into_inner();
        let links = inspect_external_links(&original).unwrap();
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].index, 1);
        assert_eq!(links[0].target, "../other.xlsx");
        assert_eq!(links[0].sheets, ["Leases", "Owners"]);
        assert!(original.starts_with(b"PK"));
    }
}
