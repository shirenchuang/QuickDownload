use super::{
    file_name, http_prefix, ignored_text, is_link_heading, link_title, read_file_bytes, remote_url,
};
use crate::{external_links::CAPACITY as INBOX_CAPACITY, portable_file::check_size};
use calamine::{DataType, Reader, SheetType, SheetVisible, Xlsx, XlsxFormulaMetadata};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{hash_map::Entry, BTreeMap, HashMap},
    io::Cursor,
    path::Path,
    sync::{Arc, LazyLock, Mutex},
};
use uuid::Uuid;

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const MAX_EXPANDED_BYTES: u64 = 96 * 1024 * 1024;
const MAX_CELLS: usize = 500_000;
const MAX_ROW: u32 = 1_048_576;
const MAX_COLUMN: u32 = 16_384;
const MAX_LINK_BYTES: usize = 16_384;
const READ_ERROR: &str = "无法读取 Excel 工作簿。请确认文件可打开，或另存为 .xlsx 后重试。";

static HYPERLINK_FORMULA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)^\s*=?\s*(?:_xlfn\.)?HYPERLINK\s*\(\s*"((?:[^"]|"")*)"\s*(?:\)|[,;](?:\s*"((?:[^"]|"")*)"\s*\)\s*$)?)"#,
    )
    .expect("fixed HYPERLINK formula pattern")
});

#[derive(Clone, Default)]
pub(crate) struct WorkbookImports(Arc<Mutex<Option<Workbook>>>);

struct Workbook {
    id: String,
    file_name: String,
    book: Xlsx<Cursor<Vec<u8>>>,
    sheets: Vec<String>,
    selected: Option<(usize, SheetColumns)>,
}

type SheetColumns = BTreeMap<u32, SheetColumn>;

#[derive(Default)]
struct SheetColumn {
    entries: Vec<(u32, Cell)>,
    heading: Option<(u32, String)>,
    total_links: usize,
}

enum Cell {
    Link(LinkTarget),
    Invalid,
    Ignored,
}

struct LinkTarget {
    url: String,
    title: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WorkbookRequest {
    pub import_id: String,
    pub sheet: usize,
    pub column: Option<u32>,
    pub first_row: Option<u32>,
    pub last_row: Option<u32>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkbookPreview {
    import_id: String,
    file_name: String,
    sheets: Vec<String>,
    sheet: usize,
    columns: Vec<ColumnOption>,
    selection: Option<ColumnPreview>,
    limit: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ColumnOption {
    index: u32,
    letter: String,
    heading: Option<String>,
    total_links: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ColumnPreview {
    index: u32,
    links: Vec<WorkbookLink>,
    valid_count: usize,
    duplicates: usize,
    invalid: usize,
    ignored: usize,
    max_row: u32,
    first_row: Option<u32>,
    last_row: Option<u32>,
}

#[derive(Serialize)]
struct WorkbookLink {
    row: u32,
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
}

impl WorkbookImports {
    pub(super) fn open(&self, path: &Path) -> Result<WorkbookPreview, String> {
        let bytes = read_file_bytes(path, MAX_BYTES, "Excel 工作簿")?;
        let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).map_err(|_| READ_ERROR)?;
        let mut expanded = 0u64;
        for index in 0..archive.len() {
            let entry = archive.by_index_raw(index).map_err(|_| READ_ERROR)?;
            expanded = expanded.saturating_add(entry.size());
            check_size(expanded, "Excel 工作簿解压后", MAX_EXPANDED_BYTES)?;
        }
        drop(archive);
        let book = Xlsx::new(Cursor::new(bytes)).map_err(|_| READ_ERROR)?;
        let sheets: Vec<_> = book
            .sheets_metadata()
            .iter()
            .filter(|sheet| {
                sheet.typ == SheetType::WorkSheet && sheet.visible == SheetVisible::Visible
            })
            .map(|sheet| sheet.name.clone())
            .collect();
        if sheets.is_empty() {
            return Err("工作簿没有可选的可见工作表".into());
        }
        let mut workbook = Workbook {
            id: Uuid::new_v4().to_string(),
            file_name: file_name(path),
            book,
            sheets,
            selected: None,
        };
        // The opening sheet is the first visible sheet with links, or the first
        // visible sheet when the workbook contains none.
        let mut initial = None;
        for (sheet, name) in workbook.sheets.iter().enumerate() {
            let data = read_sheet(&mut workbook.book, name)?;
            if data.values().any(|column| column.total_links > 0) {
                initial = Some((sheet, data));
                break;
            }
            if initial.is_none() {
                initial = Some((sheet, data));
            }
        }
        let (sheet, data) = initial.ok_or(READ_ERROR)?;
        let preview = workbook.preview(sheet, &data, None, None, None)?;
        workbook.selected = Some((sheet, data));
        *self.0.lock().map_err(|_| READ_ERROR)? = Some(workbook);
        Ok(preview)
    }

    pub(crate) fn inspect(&self, request: WorkbookRequest) -> Result<WorkbookPreview, String> {
        let mut current = self.0.lock().map_err(|_| READ_ERROR)?;
        let workbook = current
            .as_mut()
            .filter(|workbook| workbook.id == request.import_id)
            .ok_or("请重新选择 Excel 工作簿")?;
        if workbook
            .selected
            .as_ref()
            .is_none_or(|(sheet, _)| *sheet != request.sheet)
        {
            let name = workbook
                .sheets
                .get(request.sheet)
                .ok_or("请选择有效的工作表")?;
            let data = read_sheet(&mut workbook.book, name)?;
            workbook.selected = Some((request.sheet, data));
        }
        let (_, data) = workbook.selected.as_ref().ok_or(READ_ERROR)?;
        workbook.preview(
            request.sheet,
            data,
            request.column,
            request.first_row,
            request.last_row,
        )
    }

    pub(crate) fn close(&self, import_id: &str) {
        if let Ok(mut current) = self.0.lock() {
            if current
                .as_ref()
                .is_some_and(|workbook| workbook.id == import_id)
            {
                *current = None;
            }
        }
    }
}

impl Workbook {
    fn preview(
        &self,
        sheet: usize,
        data: &SheetColumns,
        column: Option<u32>,
        first_row: Option<u32>,
        last_row: Option<u32>,
    ) -> Result<WorkbookPreview, String> {
        let from = first_row.unwrap_or(1);
        let to = last_row.unwrap_or(MAX_ROW);
        if from == 0 || to > MAX_ROW || from > to {
            return Err("请选择有效的起止行号".into());
        }
        let selected = match column {
            Some(index) => Some((index, data.get(&index).ok_or("请选择有效的链接列")?)),
            None => data
                .iter()
                .max_by_key(|(index, column)| {
                    (
                        column.total_links > 0,
                        column
                            .heading
                            .as_ref()
                            .is_some_and(|(_, text)| is_link_heading(text)),
                        column.total_links,
                        std::cmp::Reverse(**index),
                    )
                })
                .map(|(index, column)| (*index, column)),
        };
        Ok(WorkbookPreview {
            import_id: self.id.clone(),
            file_name: self.file_name.clone(),
            sheets: self.sheets.clone(),
            sheet,
            columns: data
                .iter()
                .map(|(index, column)| ColumnOption {
                    index: *index,
                    letter: column_letter(*index),
                    heading: column.heading.as_ref().map(|(_, text)| text.clone()),
                    total_links: column.total_links,
                })
                .collect(),
            selection: selected.map(|(index, column)| column.preview(index, first_row, last_row)),
            limit: INBOX_CAPACITY,
        })
    }
}

impl SheetColumn {
    fn add(&mut self, row: u32, text: Option<&str>, target: Option<LinkTarget>) {
        let base = text.map(str::trim).filter(|text| !text.is_empty());
        let field = target.as_ref().map(|target| target.url.trim()).or(base);
        let parsed = field
            .filter(|text| text.len() <= MAX_LINK_BYTES)
            .and_then(remote_url);
        if target.is_none() && parsed.is_none() {
            if let Some(text) = base
                .filter(|text| !http_prefix(text) && !ignored_text(text))
                .and_then(|text| crate::engine::format_label(text, 100))
            {
                if self.heading.as_ref().is_none_or(|(prev_row, prev)| {
                    (!is_link_heading(prev) && is_link_heading(&text))
                        || (is_link_heading(prev) == is_link_heading(&text) && row < *prev_row)
                }) {
                    self.heading = Some((row, text));
                }
            }
        }
        let cell = match parsed {
            Some(url) => {
                self.total_links += 1;
                let display_title = |value: &str| {
                    (!http_prefix(value.trim()))
                        .then(|| link_title(value))
                        .flatten()
                };
                let title = target.and_then(|target| {
                    base.and_then(display_title)
                        .or_else(|| target.title.as_deref().and_then(display_title))
                });
                Cell::Link(LinkTarget { url, title })
            }
            None if field.is_none_or(ignored_text) => Cell::Ignored,
            None => Cell::Invalid,
        };
        self.entries.push((row, cell));
    }

    fn preview(&self, index: u32, first_row: Option<u32>, last_row: Option<u32>) -> ColumnPreview {
        let mut seen = HashMap::<&str, Option<usize>>::new();
        let mut result = ColumnPreview {
            index,
            links: Vec::new(),
            valid_count: 0,
            duplicates: 0,
            invalid: 0,
            ignored: 0,
            max_row: self.entries.last().map_or(1, |(row, _)| *row),
            first_row,
            last_row,
        };
        let header = self.heading.as_ref().map(|(row, _)| *row);
        let from = first_row.unwrap_or(1);
        let to = last_row.unwrap_or(MAX_ROW);
        for (row, cell) in &self.entries {
            if *row < from || *row > to || Some(*row) == header {
                continue;
            }
            match cell {
                Cell::Link(link) => match seen.entry(link.url.as_str()) {
                    Entry::Vacant(entry) => {
                        result.valid_count += 1;
                        let index =
                            (result.links.len() < INBOX_CAPACITY).then_some(result.links.len());
                        entry.insert(index);
                        if index.is_some() {
                            result.links.push(WorkbookLink {
                                row: *row,
                                url: link.url.clone(),
                                title: link.title.clone(),
                            });
                        }
                    }
                    Entry::Occupied(entry) => {
                        result.duplicates += 1;
                        if let Some(previous) =
                            entry.get().and_then(|index| result.links.get_mut(index))
                        {
                            if previous.title.is_none() {
                                previous.title.clone_from(&link.title);
                            }
                        }
                    }
                },
                Cell::Invalid => result.invalid += 1,
                Cell::Ignored => result.ignored += 1,
            }
        }
        result
    }
}

fn read_sheet(book: &mut Xlsx<Cursor<Vec<u8>>>, name: &str) -> Result<SheetColumns, String> {
    let mut targets = BTreeMap::new();
    for hyperlink in book
        .hyperlinks_by_sheet_name(name)
        .map_err(|_| READ_ERROR)?
    {
        if let Some(target) = hyperlink.target {
            targets.entry(hyperlink.range.start).or_insert(LinkTarget {
                url: target,
                title: hyperlink.displayed_text,
            });
        }
    }
    let mut reader = book.worksheet_cells_reader(name).map_err(|_| READ_ERROR)?;
    let mut columns = SheetColumns::new();
    let mut count = 0;
    while let Some(record) = reader
        .next_cell_with_formula_metadata()
        .map_err(|_| READ_ERROR)?
    {
        count += 1;
        if count > MAX_CELLS {
            return Err("工作表超过 50 万个单元格。请拆分工作表后再导入。".into());
        }
        let (row, index) = record.pos;
        if row >= MAX_ROW || index >= MAX_COLUMN {
            return Err("Excel 工作表单元格位置无效".into());
        }
        let target = targets
            .remove(&record.pos)
            .or_else(|| literal_hyperlink(record.formula.as_ref()));
        if !record.value.is_empty() || target.is_some() {
            columns
                .entry(index)
                .or_default()
                .add(row + 1, record.value.get_string(), target);
        }
    }
    if count + targets.len() > MAX_CELLS {
        return Err("工作表超过 50 万个单元格。请拆分工作表后再导入。".into());
    }
    for ((row, index), target) in targets {
        if row >= MAX_ROW || index >= MAX_COLUMN {
            return Err("Excel 工作表超链接数量或位置无效".into());
        }
        columns
            .entry(index)
            .or_default()
            .add(row + 1, None, Some(target));
    }
    columns.retain(|_, column| {
        column.entries.sort_by_key(|(row, _)| *row);
        if let Some((row, _)) = column.heading.as_ref() {
            if column
                .entries
                .iter()
                .any(|(earlier, cell)| earlier < row && matches!(cell, Cell::Link(_)))
            {
                column.heading = None;
            }
        }
        column.total_links > 0
            || column
                .heading
                .as_ref()
                .is_some_and(|(_, text)| is_link_heading(text))
    });
    Ok(columns)
}

fn literal_hyperlink(formula: Option<&XlsxFormulaMetadata>) -> Option<LinkTarget> {
    let formula = match formula? {
        XlsxFormulaMetadata::Normal { formula } | XlsxFormulaMetadata::Shared { formula, .. } => {
            formula
        }
        _ => return None,
    };
    let arguments = HYPERLINK_FORMULA.captures(formula)?;
    let read = |index| {
        arguments
            .get(index)
            .map(|value| value.as_str().replace("\"\"", "\""))
    };
    Some(LinkTarget {
        url: read(1)?,
        title: read(2),
    })
}

fn column_letter(mut index: u32) -> String {
    let mut letters = Vec::new();
    loop {
        letters.push(char::from(b'A' + (index % 26) as u8));
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters.into_iter().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::batch_import::{open_files, LinkFile};
    use std::{fs::File, io::Write};
    use zip::{write::SimpleFileOptions, ZipWriter};

    const RELS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PACKAGE: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const SHEET: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";

    fn fixture(path: &Path, links: usize) {
        let mut data = String::from(
            r#"<row r="1"><c r="A1" t="inlineStr"><is><t>参考</t></is></c><c r="B1" t="s"><v>0</v></c></row>"#,
        );
        data.push_str(r#"<row r="2"><c r="A2" t="inlineStr"><is><t>https://other.test/cover</t></is></c><c r="B2" t="s"><v>1</v></c></row>
            <row r="3"><c r="B3" t="inlineStr"><is><t>打开课程</t></is></c></row>
            <row r="4"><c r="B4" t="str"><f>HYPERLINK("https://example.test/three","第三课")</f><v>第三课</v></c></row>
            <row r="5"><c r="B5" t="str"><f>HYPERLINK("https://example.test/one?auth=a&amp;b=2";"第一课 ""示范""")</f></c></row>
            <row r="6"><c r="B6" t="inlineStr"><is><t>https://not-the-target.test/private</t></is></c></row>
            <row r="7"><c r="B7" t="inlineStr"><is><t>https://</t></is></c></row>
            <row r="8"><c r="B8" t="str"><f>HYPERLINK("https://example.test/"&amp;D8,"打开")</f><v>打开</v></c></row>"#);
        for index in 0..links {
            let row = 9 + index;
            data.push_str(&format!(
                r#"<row r="{row}"><c r="B{row}" t="inlineStr"><is><t>https://example.test/row/{row}</t></is></c></row>"#
            ));
        }
        let parts = [
            (
                "_rels/.rels",
                format!(
                    r#"<Relationships xmlns="{PACKAGE}"><Relationship Id="rId1" Type="{RELS}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/workbook.xml",
                format!(
                    r#"<workbook xmlns="{SHEET}" xmlns:r="{RELS}"><sheets><sheet name="说明" sheetId="1" r:id="rId1"/><sheet name="课程链接" sheetId="2" r:id="rId2"/><sheet name="隐藏" sheetId="3" state="hidden" r:id="rId3"/></sheets></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                format!(
                    r#"<Relationships xmlns="{PACKAGE}"><Relationship Id="rId1" Type="{RELS}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{RELS}/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="{RELS}/worksheet" Target="worksheets/sheet3.xml"/><Relationship Id="rId4" Type="{RELS}/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#
                ),
            ),
            (
                "xl/sharedStrings.xml",
                format!(
                    r#"<sst xmlns="{SHEET}"><si><t>来源链接</t></si><si><r><t>https://example.test/one?auth=a&amp;b=2</t></r></si></sst>"#
                ),
            ),
            (
                "xl/worksheets/sheet1.xml",
                format!(
                    r#"<worksheet xmlns="{SHEET}"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>课程导入说明</t></is></c></row></sheetData></worksheet>"#
                ),
            ),
            (
                "xl/worksheets/sheet2.xml",
                format!(
                    r#"<worksheet xmlns="{SHEET}" xmlns:r="{RELS}"><dimension ref="A1:XFD1048576"/><sheetData>{data}</sheetData><hyperlinks><hyperlink ref="B3" r:id="rId1"/><hyperlink ref="B6" r:id="rId2"/><hyperlink ref="B2000" r:id="rId3" display="锚点课程"/></hyperlinks></worksheet>"#
                ),
            ),
            (
                "xl/worksheets/_rels/sheet2.xml.rels",
                format!(
                    r#"<Relationships xmlns="{PACKAGE}"><Relationship Id="rId1" Type="{RELS}/hyperlink" Target="https://example.test/two" TargetMode="External"/><Relationship Id="rId2" Type="{RELS}/hyperlink" Target="file:///private/hidden" TargetMode="External"/><Relationship Id="rId3" Type="{RELS}/hyperlink" Target="https://example.test/anchor" TargetMode="External"/></Relationships>"#
                ),
            ),
            (
                "xl/worksheets/sheet3.xml",
                format!(r#"<worksheet xmlns="{SHEET}"><sheetData/></worksheet>"#),
            ),
        ];
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (entry, xml) in parts {
            zip.start_file(entry, options).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn workbook_defaults_to_the_visible_link_column_and_preserves_targets_and_rows() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("素材.XLSX");
        fixture(&path, 0);
        let state = WorkbookImports::default();
        let LinkFile::Workbook(preview) = open_files(&[path], &state).unwrap() else {
            panic!("expected a workbook")
        };
        assert_eq!(preview.sheets, ["说明", "课程链接"]);
        assert_eq!(preview.sheet, 1);
        assert_eq!(preview.file_name, "素材.XLSX");
        assert_eq!(preview.columns[1].heading.as_deref(), Some("来源链接"));
        let selection = preview.selection.unwrap();
        assert_eq!(selection.index, 1);
        assert_eq!(selection.duplicates, 1);
        assert_eq!(selection.invalid, 2);
        assert_eq!(selection.ignored, 1);
        assert_eq!(selection.max_row, 2000);
        let urls: Vec<_> = selection
            .links
            .iter()
            .map(|entry| (entry.row, entry.url.as_str()))
            .collect();
        assert_eq!(
            urls,
            [
                (2, "https://example.test/one?auth=a&b=2"),
                (3, "https://example.test/two"),
                (4, "https://example.test/three"),
                (2000, "https://example.test/anchor"),
            ]
        );
        assert_eq!(
            selection
                .links
                .iter()
                .map(|entry| entry.title.as_deref())
                .collect::<Vec<_>>(),
            [
                Some("第一课 \"示范\""),
                Some("打开课程"),
                Some("第三课"),
                Some("锚点课程"),
            ]
        );
        let query = |sheet, column, first_row, last_row| WorkbookRequest {
            import_id: preview.import_id.clone(),
            sheet,
            column,
            first_row,
            last_row,
        };
        let other = state
            .inspect(query(1, Some(0), None, None))
            .unwrap()
            .selection
            .unwrap();
        assert_eq!(other.links[0].url, "https://other.test/cover");
        let rows = state
            .inspect(query(1, Some(1), Some(3), Some(5)))
            .unwrap()
            .selection
            .unwrap();
        assert_eq!(
            rows.links.iter().map(|entry| entry.row).collect::<Vec<_>>(),
            [3, 4, 5]
        );
        assert!(state
            .inspect(query(0, None, None, None))
            .unwrap()
            .selection
            .is_none());
        assert!(state.inspect(query(1, Some(1), Some(3), Some(2))).is_err());
        state.close(&preview.import_id);
        assert!(state.inspect(query(1, None, None, None)).is_err());
    }

    #[test]
    fn workbook_limits_returned_urls_and_validates_bad_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("课程.xlsx");
        fixture(&path, 120);
        let state = WorkbookImports::default();
        let preview = state.open(&path).unwrap();
        assert_eq!(preview.limit, INBOX_CAPACITY);
        let selection = preview.selection.unwrap();
        assert_eq!(selection.valid_count, 124);
        assert_eq!(selection.links.len(), 124);
        let inbox =
            crate::external_links::Inbox::open(&directory.path().join("inbox.sqlite")).unwrap();
        let rows = serde_json::to_value(&selection.links).unwrap();
        let incoming = serde_json::from_value(rows).unwrap();
        let receipt = inbox.store_batch(incoming).unwrap();
        assert_eq!(serde_json::to_value(receipt).unwrap()["added"], 124);
        let saved = serde_json::to_value(inbox.links().unwrap()).unwrap();
        assert_eq!(saved[0]["title"], "第一课 \"示范\"");
        assert_eq!(saved[123]["title"], "锚点课程");
        assert_eq!(saved[123]["url"], "https://example.test/anchor");

        fixture(&path, INBOX_CAPACITY + 50);
        let preview = state.open(&path).unwrap();
        let selection = preview.selection.unwrap();
        assert!(selection.valid_count > INBOX_CAPACITY);
        assert_eq!(selection.links.len(), INBOX_CAPACITY);
        let last_row = selection.links.last().unwrap().row;
        let first_page = state
            .inspect(WorkbookRequest {
                import_id: preview.import_id,
                sheet: 1,
                column: Some(1),
                first_row: None,
                last_row: Some(last_row),
            })
            .unwrap()
            .selection
            .unwrap();
        assert_eq!(first_page.valid_count, INBOX_CAPACITY);
        std::fs::write(&path, "不是工作簿").unwrap();
        assert!(state.open(&path).is_err());
        File::create(&path).unwrap().set_len(MAX_BYTES + 1).unwrap();
        assert!(state.open(&path).err().unwrap().contains("16 MiB"));
        assert_eq!(column_letter(0), "A");
        assert_eq!(column_letter(26), "AA");
        assert_eq!(column_letter(16383), "XFD");
    }
}
