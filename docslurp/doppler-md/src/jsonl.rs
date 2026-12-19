//! Opt-in pdftomarkdown JSON Lines output. All offsets count UTF-8 bytes in
//! the reconstructed Markdown. Only md records contribute bytes.

use doppler_md::{Report, furniture_lines::clamp_margin_fields};
use serde_json::{Value, json};
use std::io::{self, Write};

const CHUNK_BYTES: usize = 64 * 1024;

pub struct Stream<W> {
    out: W,
    next_id: u64,
    bytes: u64,
    page_start: u64,
    pages: usize,
    furniture_truncated: Option<bool>,
    margins_truncated: Option<bool>,
    layout_dropped: Option<usize>,
    // Collect one encoded record so small serialization writes don't become syscalls.
    line: Vec<u8>,
}

impl<W: Write> Stream<W> {
    pub fn new(out: W, pages: Value, params: Value) -> io::Result<Self> {
        let mut stream = Self {
            out,
            next_id: 1,
            bytes: 0,
            page_start: 0,
            pages: 0,
            furniture_truncated: None,
            margins_truncated: None,
            layout_dropped: None,
            line: Vec::new(),
        };
        stream.record(&json!({
            "type":"header", "format":"doppler-pages/1", "version":env!("CARGO_PKG_VERSION"),
            "pages":pages, "params":params,
            "coords":{"units":"pt","origin":"top-left","box":"media","rotation":"page-rotation-applied"},
        }))?;
        stream.flush()?;
        Ok(stream)
    }

    fn record(&mut self, value: &Value) -> io::Result<()> {
        self.line.clear();
        serde_json::to_writer(&mut self.line, value)?;
        self.line.push(b'\n');
        self.out.write_all(&self.line)
    }

    pub fn annotation(&mut self, kind: &str, target: Value, data: Value) -> io::Result<()> {
        let mut row = json!({"type":kind,"v":1,"id":self.next_id});
        row["target"] = target;
        row["data"] = data;
        self.record(&row)?;
        self.next_id += 1;
        Ok(())
    }

    pub fn markdown(&mut self, page: usize, separated: bool, mut text: &str) -> io::Result<()> {
        let mut prefix = if separated { "\x0c" } else { "" };
        while !text.is_empty() || !prefix.is_empty() {
            let mut size = (CHUNK_BYTES - prefix.len()).min(text.len());
            while !text.is_char_boundary(size) {
                size -= 1;
            }
            let (chunk, rest) = text.split_at(size);
            let mut content = String::with_capacity(prefix.len() + size);
            content.push_str(prefix);
            content.push_str(chunk);
            prefix = "";
            let end = self.bytes + content.len() as u64;
            let mut data = json!({"at":self.bytes});
            data["text"] = Value::String(content);
            self.annotation("md", json!({"pages":[page], "md":[self.bytes,end]}), data)?;
            self.bytes = end;
            text = rest;
        }
        Ok(())
    }

    pub fn page(&mut self, page: usize) -> io::Result<()> {
        self.annotation("page", json!({"pages":[page],"md":[self.page_start,self.bytes]}), json!({}))?;
        self.page_start = self.bytes;
        self.pages += 1;
        Ok(())
    }

    /// Reuse the public report's existing payload definitions. Return the same report for the
    /// terminal record so fields such as truncation counters keep their usual meaning.
    pub fn annotations(&mut self, report: &Report) -> io::Result<Value> {
        let value: Value = serde_json::from_str(&report.to_json())?;
        for (field, kind) in [("page_info", "facts"), ("images", "image"), ("mathUncertainRegions", "math-region")] {
            if let Some(entries) = value[field].as_array() {
                for data in entries {
                    let page = &data["page"];
                    let mut target = json!({"pages":[page]});
                    if let Some(bbox) = data.get("bbox") {
                        target["boxes"] = json!([{"page":page,"bbox":bbox}]);
                    }
                    let mut payload = data.clone();
                    if kind == "image"
                        && let Some(asset) =
                            report.image_assets.as_ref().and_then(|assets| assets.get(data["id"].as_str()?))
                    {
                        payload["file"] = asset.path.clone().into();
                        payload["bytes"] = asset.bytes.into();
                        payload["sha256"] = asset.sha256.clone().into();
                    }
                    self.annotation(kind, target, payload)?;
                }
            }
        }
        if let Some(layout) = &report.layout_records {
            for block in &layout.blocks {
                let page = block.page;
                let mut target = json!({"pages":[page]});
                if let Some(bbox) = block.bbox {
                    target["boxes"] = json!([{"page":page,"bbox":bbox}]);
                }
                self.annotation("layout", target, json!({"order":block.order,"kind":block.kind}))?;
            }
            self.layout_dropped = Some(layout.dropped);
        }
        self.tables(report, value["tables"].as_array().map(Vec::as_slice).unwrap_or_default())?;
        if let Some(lines) = &report.furniture {
            for line in &lines.lines {
                self.annotation(
                    "furniture",
                    json!({"pages":[line.page]}),
                    json!({"edge":line.edge.as_str(),"text":line.text}),
                )?;
            }
            self.furniture_truncated = Some(lines.truncated);
            if !lines.margins.is_empty() || lines.margins_truncated {
                let round4 = |v: f64| (v * 10_000.0).round() / 10_000.0;
                for m in &lines.margins {
                    let (y0, y1, size_ratio, gap_ratio) = clamp_margin_fields(m);
                    self.annotation(
                        "margin",
                        json!({"pages":[m.page]}),
                        json!({
                            "edge": m.edge.as_str(),
                            "y0": round4(y0),
                            "y1": round4(y1),
                            "sizeRatio": round4(size_ratio),
                            "gapRatio": round4(gap_ratio),
                            "ruleSep": m.rule_sep,
                            "text": m.text,
                        }),
                    )?;
                }
                self.margins_truncated = Some(lines.margins_truncated);
            }
        }
        Ok(value)
    }

    // The joiner consumes the last table on its first page and the first table on
    // each continuation page. A page can end one join and start another. Keep all
    // other tables on those pages, even when the table-note cap cut a page short.
    fn tables(&mut self, report: &Report, notes: &[Value]) -> io::Result<()> {
        let mut fragments = vec![false; notes.len()];
        for table in &report.joined_tables {
            let mut pages = Vec::new();
            let mut boxes = Vec::new();
            for page in table.start_page..=table.end_page {
                pages.push(page);
                let page_no = u64::from(page);
                let index = if page == table.start_page {
                    if report.first_dropped_table_page == Some(page) {
                        continue;
                    }
                    notes.partition_point(|n| n["page"].as_u64() <= Some(page_no)).checked_sub(1)
                } else {
                    Some(notes.partition_point(|n| n["page"].as_u64() < Some(page_no)))
                };
                if let Some(i) = index.filter(|&i| notes.get(i).is_some_and(|n| n["page"] == page)) {
                    fragments[i] = true;
                    boxes.push(json!({"page":page,"bbox":notes[i]["bbox"]}));
                }
            }
            let mut target = json!({"pages":pages});
            if !boxes.is_empty() {
                target["boxes"] = Value::Array(boxes);
            }
            self.annotation("table", target, json!({"joined":true,"rows":table.rows}))?;
        }
        for (data, joined) in notes.iter().zip(fragments) {
            if !joined {
                let page = &data["page"];
                self.annotation(
                    "table",
                    json!({"pages":[page],"boxes":[{"page":page,"bbox":data["bbox"]}]}),
                    data.clone(),
                )?;
            }
        }
        Ok(())
    }

    pub fn end(&mut self, status: &str, code: u8, report: Value) -> io::Result<()> {
        let mut end = json!({
            "type":"end","status":status,"code":code,"pages":self.pages,"bytes":self.bytes
        });
        end["report"] = report;
        if let Some(truncated) = self.furniture_truncated {
            end["furniture_truncated"] = truncated.into();
        }
        if let Some(truncated) = self.margins_truncated {
            end["margins_truncated"] = truncated.into();
        }
        if let Some(dropped) = self.layout_dropped {
            end["layout_dropped"] = dropped.into();
        }
        self.record(&end)?;
        self.flush()
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joined_table_owns_only_the_joined_fragments() {
        let mut report = Report::default();
        report.joined_tables.push(doppler_md::JoinedTable { start_page: 1, end_page: 2, rows: 8 });
        let notes = [
            json!({"page":1,"bbox":[0,0,5,5]}),
            json!({"page":1,"bbox":[0,5,5,10]}),
            json!({"page":2,"bbox":[1,0,6,3]}),
            json!({"page":2,"bbox":[1,5,6,10]}),
        ];
        let mut out = Vec::new();
        let mut stream = Stream::new(&mut out, Value::Null, Value::Null).unwrap();
        stream.tables(&report, &notes).unwrap();
        let rows: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .skip(1)
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[0]["target"]["boxes"],
            json!([{"page":1,"bbox":notes[1]["bbox"]},{"page":2,"bbox":notes[2]["bbox"]}])
        );
        assert_eq!(rows[1]["data"], notes[0]);
        assert_eq!(rows[2]["data"], notes[3]);
        // If a cap dropped the last table on the first page, its earlier neighbor still stands.
        report.first_dropped_table_page = Some(1);
        let mut out = Vec::new();
        let mut stream = Stream::new(&mut out, Value::Null, Value::Null).unwrap();
        stream.tables(&report, &notes[..1]).unwrap();
        assert_eq!(std::str::from_utf8(&out).unwrap().lines().count(), 3);
    }

    #[test]
    fn chunks_and_page_ranges_count_utf8_bytes() {
        let mut output = Vec::new();
        let mut stream = Stream::new(&mut output, json!([3, 4]), json!({})).unwrap();
        let first = format!("{}🦊\n\"\\", "x".repeat(CHUNK_BYTES - 1));
        stream.markdown(3, false, &first).unwrap();
        stream.page(3).unwrap();
        stream.markdown(4, true, "").unwrap();
        stream.page(4).unwrap();
        stream.end("ok", 0, json!({})).unwrap();
        let rows: Vec<Value> =
            std::str::from_utf8(&output).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(rows[1]["target"]["md"], json!([0, CHUNK_BYTES - 1]));
        assert_eq!(rows[2]["data"]["at"], CHUNK_BYTES - 1);
        assert_eq!(rows[2]["data"]["text"], "🦊\n\"\\");
        assert_eq!(rows[3]["target"]["md"], json!([0, first.len()]));
        assert_eq!(rows[5]["target"]["md"], json!([first.len(), first.len() + 1]));
        assert_eq!(rows[6]["bytes"], first.len() + 1);
        assert_eq!(rows[6]["pages"], 2);
    }

    #[test]
    fn emits_margin_annotations_and_truncation_only_when_present() {
        let mut report = Report::default();
        let mut furn = doppler_md::furniture_lines::FurnitureLines::default();
        furn.margins.push(doppler_md::furniture_lines::MarginLine {
            page: 1,
            edge: doppler_md::furniture_lines::Edge::Top,
            y0: 0.04123,
            y1: 0.05678,
            size_ratio: 0.85,
            gap_ratio: 2.14,
            rule_sep: true,
            text: "Running Header".into(),
        });
        furn.margins_truncated = true;
        report.furniture = Some(furn);
        let mut out = Vec::new();
        let mut stream = Stream::new(&mut out, json!([1]), json!({})).unwrap();
        let rep = stream.annotations(&report).unwrap();
        stream.end("ok", 0, rep).unwrap();
        let rows: Vec<Value> =
            std::str::from_utf8(&out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let margin = rows.iter().find(|r| r["type"] == "margin").expect("margin record");
        assert_eq!(margin["target"]["pages"], json!([1]));
        assert_eq!(margin["data"]["edge"], "top");
        assert_eq!(margin["data"]["y0"], 0.0412);
        assert_eq!(margin["data"]["y1"], 0.0568);
        assert_eq!(margin["data"]["sizeRatio"], 0.85);
        assert_eq!(margin["data"]["gapRatio"], 2.14);
        assert_eq!(margin["data"]["ruleSep"], true);
        assert_eq!(margin["data"]["text"], "Running Header");
        let end = rows.last().unwrap();
        assert_eq!(end["margins_truncated"], true);
    }
}
