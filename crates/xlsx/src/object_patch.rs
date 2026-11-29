//! Preserve imported Excel drawings when only existing object positions change.
//! This patches DrawingML geometry in place, rather than reserializing chart/picture/VBA parts.
use std::collections::HashMap;
use std::io::{Cursor, Read};
use gridcraft_model::{Anchor, Sheet, Workbook};
use crate::{IoError, package::{Package, ZipOut, normalize}, xml};

fn emu(px: f64) -> i64 { (px.max(0.0) * 9525.0).round() as i64 }

fn xml_number(s: &mut String, tag: &str, val: i64) -> Result<(), IoError> {
    let start = format!("<xdr:{tag}>");
    let end = format!("</xdr:{tag}>");
    let begin = s.find(&start).ok_or_else(|| IoError::Format(format!("missing {tag} DrawingML coordinate")))? + start.len();
    let stop = s[begin..].find(&end).ok_or_else(|| IoError::Format(format!("unclosed {tag} coordinate")))? + begin;
    s.replace_range(begin..stop, &val.to_string());
    Ok(())
}

fn marker(s: &mut String, tag: &str, col: u32, row: u32, dx: f64, dy: f64) -> Result<(), IoError> {
    let start = format!("<xdr:{tag}>");
    let end = format!("</xdr:{tag}>");
    let begin = s.find(&start).ok_or_else(|| IoError::Format(format!("missing {tag} marker")))?;
    let stop = s[begin..].find(&end).ok_or_else(|| IoError::Format(format!("unclosed {tag} marker")))? + begin + end.len();
    let mut fragment = s[begin..stop].to_string();
    for (name, value) in [("col", col as i64), ("colOff", emu(dx)), ("row", row as i64), ("rowOff", emu(dy))] {
        xml_number(&mut fragment, name, value)?;
    }
    s.replace_range(begin..stop, &fragment);
    Ok(())
}

fn attr_number(s: &mut String, tag: &str, key: &str, val: i64) -> Result<(), IoError> {
    let open = format!("<xdr:{tag}");
    let begin = s.find(&open).ok_or_else(|| IoError::Format(format!("missing {tag} geometry")))?;
    let end = s[begin..].find('>').ok_or_else(|| IoError::Format(format!("broken {tag} geometry")))? + begin;
    let prefix = format!("{key}=\"");
    let start = s[begin..end].find(&prefix).ok_or_else(|| IoError::Format(format!("missing {key} attribute")))?
        + begin + prefix.len();
    let stop = s[start..].find('"').ok_or_else(|| IoError::Format("unclosed DrawingML attribute".into()))? + start;
    s.replace_range(start..stop, &val.to_string());
    Ok(())
}

fn patch_anchor(original: &str, tag: &str, moved: &Anchor, sheet: &Sheet) -> Result<String, IoError> {
    let mut xml = original.to_string();
    let x = sheet.col_left(moved.cell.col) + moved.dx as f64;
    let y = sheet.row_top(moved.cell.row) + moved.dy as f64;
    match tag {
        "twoCellAnchor" => {
            marker(&mut xml, "from", moved.cell.col, moved.cell.row, moved.dx as f64, moved.dy as f64)?;
            let end_x = x + moved.width.max(0.0) as f64;
            let end_y = y + moved.height.max(0.0) as f64;
            let last_col = sheet.col_at(end_x);
            let last_row = sheet.row_at(end_y);
            marker(&mut xml, "to", last_col, last_row, end_x - sheet.col_left(last_col), end_y - sheet.row_top(last_row))?;
        }
        "oneCellAnchor" => {
            marker(&mut xml, "from", moved.cell.col, moved.cell.row, moved.dx as f64, moved.dy as f64)?;
            attr_number(&mut xml, "ext", "cx", emu(moved.width.max(0.0) as f64))?;
            attr_number(&mut xml, "ext", "cy", emu(moved.height.max(0.0) as f64))?;
        }
        "absoluteAnchor" => {
            attr_number(&mut xml, "pos", "x", emu(x))?;
            attr_number(&mut xml, "pos", "y", emu(y))?;
            attr_number(&mut xml, "ext", "cx", emu(moved.width.max(0.0) as f64))?;
            attr_number(&mut xml, "ext", "cy", emu(moved.height.max(0.0) as f64))?;
        }
        _ => return Err(IoError::Format("unsupported drawing anchor".into())),
    }
    Ok(xml)
}
fn same_anchor(a: &Anchor, b: &Anchor) -> bool {
    a.cell == b.cell && a.mode == b.mode
        && (a.dx - b.dx).abs() < 1.0 && (a.dy - b.dy).abs() < 1.0
        && (a.width - b.width).abs() < 1.0 && (a.height - b.height).abs() < 1.0
}

fn patch_drawing(original_xml: &[u8], before: &Sheet, after: &Sheet) -> Result<Vec<u8>, IoError> {
    let src = std::str::from_utf8(original_xml).map_err(|e| IoError::Xml(e.to_string()))?;
    let mut result = String::with_capacity(src.len() + 64);
    let mut cursor = 0;
    let mut shapes = 0;
    let mut images = 0;
    let mut charts = 0;
    const TAGS: [&str; 3] = ["twoCellAnchor", "oneCellAnchor", "absoluteAnchor"];
    loop {
        let next = TAGS.iter()
            .filter_map(|t| src[cursor..].find(&format!("<xdr:{t}")).map(|pos| (cursor + pos, *t)))
            .min_by_key(|(pos, _)| *pos);
        let Some((start, kind)) = next else { break };
        let close = format!("</xdr:{kind}>");
        let end = src[start..].find(&close).ok_or_else(|| IoError::Format("unclosed drawing anchor".into()))?
            + start + close.len();
        let chunk = &src[start..end];
        let part = xml::parse(chunk.as_bytes())?;
        let (base, moved) = if part.child("pic").is_some() {
            let x = before.images.get(images).ok_or_else(|| IoError::Format("unmatched drawing image".into()))?;
            let y = after.images.get(images).ok_or_else(|| IoError::Format("missing image".into()))?;
            images += 1;
            (x.anchor, y.anchor)
        } else if part.child("sp").is_some() || part.child("cxnSp").is_some() {
            let x = before.shapes.get(shapes).ok_or_else(|| IoError::Format("unmatched drawing shape".into()))?;
            let y = after.shapes.get(shapes).ok_or_else(|| IoError::Format("missing shape".into()))?;
            shapes += 1;
            (x.anchor, y.anchor)
        } else if part.child("graphicFrame").is_some() {
            let x = before.charts.get(charts).ok_or_else(|| IoError::Format("unmatched drawing chart".into()))?;
            let y = after.charts.get(charts).ok_or_else(|| IoError::Format("missing chart".into()))?;
            charts += 1;
            (x.anchor, y.anchor)
        } else {
            return Err(IoError::Format("unknown drawing object; save refused to avoid losing it".into()));
        };
        let imported = crate::drawing::read_anchor(&part, before)
            .ok_or_else(|| IoError::Format("could not read original DrawingML marker".into()))?;
        if !same_anchor(&imported, &base) {
            return Err(IoError::Format("drawing XML and imported object positions differ; save refused".into()));
        }
        if base.mode != moved.mode {
            return Err(IoError::Format("changing imported drawing anchor modes is not yet supported".into()));
        }
        result.push_str(&src[cursor..start]);
        if base == moved {
            result.push_str(chunk);
        } else {
            result.push_str(&patch_anchor(chunk, kind, &moved, after)?);
        }
        cursor = end;
    }
    result.push_str(&src[cursor..]);
    if shapes != before.shapes.len() || images != before.images.len() || charts != before.charts.len() {
        return Err(IoError::Format("unmatched imported DrawingML objects; save refused".into()));
    }
    Ok(result.into_bytes())
}

/// Patch only object positions. Every unrelated package part, including VBA
/// and external workbook links, is copied without modifying its uncompressed bytes.
pub fn patch_object_anchors(original: &[u8], before: &Workbook, after: &Workbook) -> Result<Vec<u8>, IoError> {
    if before.sheets.len() != after.sheets.len() {
        return Err(IoError::Format("worksheet count changed".into()));
    }
    let mut package = Package::open(original)?;
    let top = package.rels("")?;
    let book_part = top.iter().find(|r| r.kind == "officeDocument").map(|r| r.target.clone())
        .unwrap_or_else(|| "xl/workbook.xml".into());
    let book = package.read_xml(&book_part)?.ok_or_else(|| IoError::Format("missing workbook".into()))?;
    let rels = package.rels(&book_part)?;
    let sheets: Vec<_> = book.child("sheets").into_iter().flat_map(|s| s.kids("sheet"))
        .filter_map(|s| {
            let id = s.attr("id")?;
            rels.iter().find(|r| r.id == id && r.kind == "worksheet").map(|r| r.target.clone())
        }).collect();
    if sheets.len() != before.sheets.len() {
        return Err(IoError::Format("worksheet relationships do not match workbook".into()));
    }
    let mut replacements = HashMap::new();
    for (i, (old, edited)) in before.sheets.iter().zip(&after.sheets).enumerate() {
        if old.shapes == edited.shapes && old.images == edited.images && old.charts == edited.charts {
            continue;
        }
        let drawing = package.rels(&sheets[i])?.into_iter().find(|r| r.kind == "drawing" && !r.external)
            .ok_or_else(|| IoError::Format(format!("no DrawingML relation on {}", old.name)))?;
        let raw = package.read(&drawing.target)?.ok_or_else(|| IoError::Format("missing drawing part".into()))?;
        replacements.insert(normalize(&drawing.target), patch_drawing(&raw, old, edited)?);
    }
    if replacements.is_empty() { return Ok(original.to_vec()); }
    let mut archive = zip::ZipArchive::new(Cursor::new(original)).map_err(|e| IoError::Zip(e.to_string()))?;
    let mut output = ZipOut::new();
    for i in 0..archive.len() {
        let mut file = archive.by_index(i).map_err(|e| IoError::Zip(e.to_string()))?;
        let name = file.name().to_string();
        if let Some(changed) = replacements.get(&normalize(&name)) {
            output.add(&name, changed)?;
        } else {
            let mut untouched = Vec::new();
            file.read_to_end(&mut untouched).map_err(|e| IoError::Zip(e.to_string()))?;
            output.add(&name, &untouched)?;
        }
    }
    output.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gridcraft_model::AnchorMode;
    use gridcraft_core::CellRef;

    #[test]
    fn moved_anchor_preserves_picture_payload_and_changes_coordinates() {
        let sheet = Sheet::new("Test");
        let original = r#"<xdr:twoCellAnchor><xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>2</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from><xdr:to><xdr:col>2</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>3</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:to><xdr:pic><xdr:blipFill preserve="yes"/></xdr:pic></xdr:twoCellAnchor>"#;
        let moved = Anchor { cell: CellRef::new(5, 4), dx: 7.0, dy: 3.0, width: 64.0, height: 20.0, mode: AnchorMode::MoveAndSize };
        let updated = patch_anchor(original, "twoCellAnchor", &moved, &sheet).unwrap();
        assert!(updated.contains("<xdr:col>4</xdr:col>"));
        assert!(updated.contains("<xdr:row>5</xdr:row>"));
        assert!(updated.contains("<xdr:colOff>66675</xdr:colOff>"));
        assert!(updated.contains("preserve=\"yes\""));
    }

    #[test]
    fn macro_enabled_package_keeps_original_vba_bytes_after_shape_move() {
        use gridcraft_model::{Workbook, Shape, ShapeKind, Color};
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        let drawing = concat!(
            "<xdr:wsDr><xdr:oneCellAnchor>",
            "<xdr:from><xdr:col>1</xdr:col><xdr:colOff>0</xdr:colOff><xdr:row>2</xdr:row><xdr:rowOff>0</xdr:rowOff></xdr:from>",
            "<xdr:ext cx=\"609600\" cy=\"190500\"/><xdr:sp><xdr:spPr/></xdr:sp>",
            "<xdr:clientData/></xdr:oneCellAnchor></xdr:wsDr>"
        );
        for (name, contents) in [
            ("xl/workbook.xml", "<workbook><sheets><sheet name=\"Map\" r:id=\"rId1\"/></sheets></workbook>"),
            ("xl/_rels/workbook.xml.rels", "<Relationships><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/></Relationships>"),
            ("xl/worksheets/sheet1.xml", "<worksheet/>"),
            ("xl/worksheets/_rels/sheet1.xml.rels", "<Relationships><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/drawing\" Target=\"../drawings/drawing1.xml\"/></Relationships>"),
            ("xl/drawings/drawing1.xml", drawing),
            ("xl/vbaProject.bin", "original_vba_data_must_not_change"),
            ("xl/externalLinks/externalLink1.xml", "<externalLink preserved=\"yes\"/>"),
        ] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        let original = zip.finish().unwrap().into_inner();
        let mut before = Workbook::new();
        let shape = Shape {
            id: 10,
            kind: ShapeKind::TextBox,
            anchor: Anchor { cell: CellRef::new(2, 1), dx: 0.0, dy: 0.0, width: 64.0, height: 20.0, mode: AnchorMode::MoveOnly },
            fill: Color::Auto, fill_opacity: 1.0, line: Color::Auto, text: "Well".into(), rich_runs: vec![],
            text_hcenter: false, text_vcenter: false,
        };
        before.sheet_mut(0).unwrap().shapes.push(shape);
        let mut after = before.clone();
        after.sheet_mut(0).unwrap().shapes[0].anchor.cell = CellRef::new(5, 4);
        let output = patch_object_anchors(&original, &before, &after).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(output)).unwrap();
        let mut vba = String::new();
        archive.by_name("xl/vbaProject.bin").unwrap().read_to_string(&mut vba).unwrap();
        assert_eq!(vba, "original_vba_data_must_not_change");
        let mut link = String::new();
        archive.by_name("xl/externalLinks/externalLink1.xml").unwrap().read_to_string(&mut link).unwrap();
        assert_eq!(link, "<externalLink preserved=\"yes\"/>");
        let mut changed_drawing = String::new();
        archive.by_name("xl/drawings/drawing1.xml").unwrap().read_to_string(&mut changed_drawing).unwrap();
        assert!(changed_drawing.contains("<xdr:col>4</xdr:col>"));
        assert!(changed_drawing.contains("<xdr:row>5</xdr:row>"));
        assert!(changed_drawing.contains("<xdr:sp><xdr:spPr/></xdr:sp>"));
    }
}
