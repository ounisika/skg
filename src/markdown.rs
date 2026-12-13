//! Markdown → egui 渲染。
//!
//! 支持：标题、段落、粗体/斜体/删除线、行内代码、代码块、列表（有序/无序/嵌套）、
//! 引用、分隔线、GFM 表格、任务列表、链接，以及 `$…$` / `$$…$$` 公式占位
//! （pulldown-cmark 的 ENABLE_MATH 事件，后续接排版引擎即可替换此处）。
//!
//! 软换行按「换行」处理（适合一条一句的笔记），而不是合并成空格。

use eframe::egui;
use egui::text::{LayoutJob, TextFormat};
use egui::{FontId, Margin, RichText, Stroke};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use crate::math::{inline_math_text, MathRenderer};
use crate::theme::palette;

const BODY_SIZE: f32 = 15.0;

#[derive(Debug, Clone, Default)]
struct Style {
    bold: bool,
    italic: bool,
    strike: bool,
}

#[derive(Debug, Clone)]
enum Inline {
    Text {
        text: String,
        bold: bool,
        italic: bool,
        strike: bool,
    },
    Code(String),
    Math(String),
    Link {
        text: String,
        url: String,
    },
    Break,
}

#[derive(Debug, Clone)]
enum Block {
    Heading(u8, Vec<Inline>),
    Paragraph(Vec<Inline>),
    List {
        ordered: bool,
        start: u64,
        items: Vec<Vec<Block>>,
    },
    Quote(Vec<Block>),
    Code {
        lang: String,
        text: String,
    },
    Rule,
    Table {
        head: Vec<Vec<Inline>>,
        rows: Vec<Vec<Vec<Inline>>>,
    },
    Math(String),
}

fn parser_options() -> Options {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_MATH);
    opts
}

/// 无缓存的渲染（测试用）。
#[cfg(test)]
pub fn render(ui: &mut egui::Ui, text: &str, math: &mut MathRenderer) {
    let blocks = parse(Parser::new_ext(text, parser_options()));
    render_blocks(ui, &blocks, math);
}

/// 带解析缓存的视图：同一段内容只解析一次，避免每帧重新跑 Markdown 解析。
pub struct MarkdownView {
    key: u64,
    blocks: Vec<Block>,
}

impl MarkdownView {
    pub fn new() -> Self {
        Self {
            key: fnv_text(""),
            blocks: Vec::new(),
        }
    }

    pub fn render(&mut self, ui: &mut egui::Ui, text: &str, math: &mut MathRenderer) {
        let key = fnv_text(text);
        if key != self.key {
            self.blocks = parse(Parser::new_ext(text, parser_options()));
            self.key = key;
        }
        render_blocks(ui, &self.blocks, math);
    }
}

fn fnv_text(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

// ---------- 解析 ----------

struct ListBuilder {
    ordered: bool,
    start: u64,
    items: Vec<Vec<Block>>,
}

struct TableBuilder {
    head: Vec<Vec<Inline>>,
    rows: Vec<Vec<Vec<Inline>>>,
    row: Vec<Vec<Inline>>,
    cell: String,
    in_head: bool,
}

#[derive(Default)]
struct State {
    containers: Vec<Vec<Block>>,
    lists: Vec<ListBuilder>,
    inline: Vec<Inline>,
    style: Style,
    link: Option<(String, String)>,
    code: Option<(String, String)>,
    table: Option<TableBuilder>,
    heading_level: Option<u8>,
}

impl State {
    fn new() -> Self {
        Self {
            containers: vec![Vec::new()],
            ..Default::default()
        }
    }

    fn push_block(&mut self, block: Block) {
        if let Some(cur) = self.containers.last_mut() {
            cur.push(block);
        }
    }

    fn flush_paragraph(&mut self) {
        if !self.inline.is_empty() {
            let inlines = std::mem::take(&mut self.inline);
            self.push_block(Block::Paragraph(inlines));
        }
    }

    fn text(&mut self, text: &str) {
        if let Some((_, buf)) = self.code.as_mut() {
            buf.push_str(text);
            return;
        }
        if let Some(table) = self.table.as_mut() {
            table.cell.push_str(text);
            return;
        }
        if let Some((_, buf)) = self.link.as_mut() {
            buf.push_str(text);
            return;
        }
        self.inline.push(Inline::Text {
            text: text.to_string(),
            bold: self.style.bold,
            italic: self.style.italic,
            strike: self.style.strike,
        });
    }
}

fn parse<'a>(events: impl Iterator<Item = Event<'a>>) -> Vec<Block> {
    let mut st = State::new();

    for event in events {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {}
                Tag::Heading { level, .. } => {
                    st.inline.clear();
                    st.heading_level = Some(heading_num(level));
                }
                Tag::Strong => st.style.bold = true,
                Tag::Emphasis => st.style.italic = true,
                Tag::Strikethrough => st.style.strike = true,
                Tag::Link { dest_url, .. } => {
                    st.link = Some((dest_url.to_string(), String::new()));
                }
                Tag::Image { dest_url, .. } => {
                    st.link = Some((dest_url.to_string(), String::new()));
                }
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => info.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    st.code = Some((lang, String::new()));
                }
                Tag::BlockQuote(_) => {
                    st.flush_paragraph();
                    st.containers.push(Vec::new());
                }
                Tag::List(start) => {
                    st.lists.push(ListBuilder {
                        ordered: start.is_some(),
                        start: start.unwrap_or(1),
                        items: Vec::new(),
                    });
                }
                Tag::Item => {
                    st.flush_paragraph();
                    st.containers.push(Vec::new());
                }
                Tag::Table(_) => {
                    st.flush_paragraph();
                    st.table = Some(TableBuilder {
                        head: Vec::new(),
                        rows: Vec::new(),
                        row: Vec::new(),
                        cell: String::new(),
                        in_head: false,
                    });
                }
                Tag::TableHead => {
                    if let Some(t) = st.table.as_mut() {
                        t.in_head = true;
                    }
                }
                Tag::TableRow => {
                    if let Some(t) = st.table.as_mut() {
                        t.row.clear();
                    }
                }
                Tag::TableCell => {
                    if let Some(t) = st.table.as_mut() {
                        t.cell.clear();
                    }
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => st.flush_paragraph(),
                TagEnd::Heading(_) => {
                    let inlines = std::mem::take(&mut st.inline);
                    let level = st.heading_level.unwrap_or(1);
                    st.push_block(Block::Heading(level, inlines));
                }
                TagEnd::Strong => st.style.bold = false,
                TagEnd::Emphasis => st.style.italic = false,
                TagEnd::Strikethrough => st.style.strike = false,
                TagEnd::Link | TagEnd::Image => {
                    if let Some((url, text)) = st.link.take() {
                        let text = if text.is_empty() {
                            "链接".to_string()
                        } else {
                            text
                        };
                        st.inline.push(Inline::Link { text, url });
                    }
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, text)) = st.code.take() {
                        st.push_block(Block::Code {
                            lang,
                            text: text.trim_end().to_string(),
                        });
                    }
                }
                TagEnd::BlockQuote(_) => {
                    let inner = st.containers.pop().unwrap_or_default();
                    st.push_block(Block::Quote(inner));
                }
                TagEnd::Item => {
                    st.flush_paragraph();
                    let item = st.containers.pop().unwrap_or_default();
                    if let Some(list) = st.lists.last_mut() {
                        list.items.push(item);
                    }
                }
                TagEnd::List(_) => {
                    if let Some(list) = st.lists.pop() {
                        st.push_block(Block::List {
                            ordered: list.ordered,
                            start: list.start,
                            items: list.items,
                        });
                    }
                }
                TagEnd::TableHead => {
                    if let Some(t) = st.table.as_mut() {
                        t.in_head = false;
                    }
                }
                TagEnd::TableCell => {
                    if let Some(t) = st.table.as_mut() {
                        let text = std::mem::take(&mut t.cell);
                        t.row.push(vec![Inline::Text {
                            text,
                            bold: false,
                            italic: false,
                            strike: false,
                        }]);
                    }
                }
                TagEnd::TableRow => {
                    if let Some(t) = st.table.as_mut() {
                        let row = std::mem::take(&mut t.row);
                        if t.in_head {
                            t.head = row;
                        } else {
                            t.rows.push(row);
                        }
                    }
                }
                TagEnd::Table => {
                    if let Some(t) = st.table.take() {
                        st.push_block(Block::Table {
                            head: t.head,
                            rows: t.rows,
                        });
                    }
                }
                _ => {}
            },
            Event::Text(text) => st.text(&text),
            Event::Code(text) => {
                st.inline.push(Inline::Code(text.to_string()));
            }
            Event::InlineMath(text) => {
                st.inline.push(Inline::Math(text.to_string()));
            }
            Event::DisplayMath(text) => {
                st.flush_paragraph();
                st.push_block(Block::Math(text.to_string()));
            }
            Event::SoftBreak | Event::HardBreak => st.inline.push(Inline::Break),
            Event::Rule => {
                st.flush_paragraph();
                st.push_block(Block::Rule);
            }
            Event::TaskListMarker(checked) => st.inline.push(Inline::Text {
                text: if checked { "☑ " } else { "☐ " }.to_string(),
                bold: false,
                italic: false,
                strike: false,
            }),
            Event::Html(text) => st.text(&text),
            _ => {}
        }
    }

    st.flush_paragraph();
    st.containers.pop().unwrap_or_default()
}

fn heading_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

// ---------- 渲染 ----------

fn render_blocks(ui: &mut egui::Ui, blocks: &[Block], math: &mut MathRenderer) {
    for block in blocks {
        render_block(ui, block, math);
    }
}

fn render_block(ui: &mut egui::Ui, block: &Block, math: &mut MathRenderer) {
    match block {
        Block::Heading(level, inlines) => {
            let size = match level {
                1 => 22.0,
                2 => 19.0,
                3 => 16.5,
                _ => 15.5,
            };
            let job = build_job(inlines, size, ui.available_width(), true);
            ui.label(job);
            ui.add_space(6.0);
        }
        Block::Paragraph(inlines) => {
            let job = build_job(inlines, BODY_SIZE, ui.available_width(), false);
            let links = links_in(inlines);
            if links.len() == 1 {
                let resp = ui.add(egui::Label::new(job).sense(egui::Sense::click()));
                if resp.clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(links[0].clone()));
                }
                resp.on_hover_cursor(egui::CursorIcon::PointingHand);
            } else {
                ui.label(job);
            }
            ui.add_space(8.0);
        }
        Block::List {
            ordered,
            start,
            items,
        } => {
            for (idx, item) in items.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    let marker = if *ordered {
                        format!("{}.", start + idx as u64)
                    } else {
                        "•".to_string()
                    };
                    ui.add_sized(
                        egui::vec2(22.0, BODY_SIZE + 5.0),
                        egui::Label::new(
                            RichText::new(marker)
                                .size(BODY_SIZE)
                                .color(palette::accent()),
                        ),
                    );
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        render_blocks(ui, item, math);
                    });
                });
            }
            ui.add_space(4.0);
        }
        Block::Quote(inner) => {
            egui::Frame::NONE
                .fill(palette::md_quote_bg())
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    render_blocks(ui, inner, math);
                });
            ui.add_space(8.0);
        }
        Block::Code { lang, text } => {
            egui::Frame::NONE
                .fill(palette::md_code_bg())
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if !lang.is_empty() {
                        ui.label(RichText::new(lang).size(10.5).color(palette::muted()));
                        ui.add_space(2.0);
                    }
                    ui.label(
                        RichText::new(text)
                            .monospace()
                            .size(13.0)
                            .color(palette::ink()),
                    );
                });
            ui.add_space(10.0);
        }
        Block::Rule => {
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(8.0);
        }
        Block::Table { head, rows } => {
            egui::Frame::NONE
                .fill(palette::surface())
                .stroke(Stroke::new(1.0, palette::hairline()))
                .corner_radius(egui::CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    let id = ui.next_auto_id();
                    egui::Grid::new(id)
                        .striped(true)
                        .spacing([18.0, 6.0])
                        .show(ui, |ui| {
                            for cell in head {
                                ui.label(build_job(cell, BODY_SIZE, 240.0, true));
                            }
                            ui.end_row();
                            for row in rows {
                                for cell in row {
                                    ui.label(build_job(cell, BODY_SIZE, 240.0, false));
                                }
                                ui.end_row();
                            }
                        });
                });
            ui.add_space(10.0);
        }
        Block::Math(tex) => {
            let ppp = ui.ctx().pixels_per_point();
            if let Some(handle) = math.texture(ui.ctx(), tex, ppp) {
                let natural = handle.resolution_vec2() / ppp;
                let width = natural.x.min(ui.available_width()).max(1.0);
                let scale = width / natural.x.max(1.0);
                let shown = egui::vec2(width, natural.y * scale);
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.add_space(((ui.available_width() - shown.x) * 0.5).max(0.0));
                    ui.image((handle.id(), shown));
                });
                ui.add_space(8.0);
            } else {
                egui::Frame::NONE
                    .fill(palette::md_math_bg())
                    .corner_radius(egui::CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new(inline_math_text(tex))
                                    .size(14.0)
                                    .color(palette::ink()),
                            );
                        });
                    });
                ui.add_space(10.0);
            }
        }
    }
}

fn build_job(inlines: &[Inline], size: f32, wrap: f32, strong: bool) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap;

    for inline in inlines {
        match inline {
            Inline::Text {
                text,
                bold,
                italic,
                strike,
            } => {
                let color = if strong || *bold {
                    palette::strong()
                } else {
                    palette::ink()
                };
                let fmt = TextFormat {
                    font_id: FontId::proportional(size),
                    color,
                    italics: *italic,
                    strikethrough: if *strike {
                        Stroke::new(1.0, color)
                    } else {
                        Stroke::NONE
                    },
                    ..Default::default()
                };
                job.append(text, 0.0, fmt);
            }
            Inline::Code(text) => {
                let fmt = TextFormat {
                    font_id: FontId::monospace(size * 0.9),
                    color: palette::ink(),
                    background: palette::md_code_bg(),
                    ..Default::default()
                };
                job.append(text, 0.0, fmt);
            }
            Inline::Math(tex) => {
                let fmt = TextFormat {
                    font_id: FontId::proportional(size),
                    color: palette::ink(),
                    ..Default::default()
                };
                job.append(&inline_math_text(tex), 0.0, fmt);
            }
            Inline::Link { text, .. } => {
                let fmt = TextFormat {
                    font_id: FontId::proportional(size),
                    color: palette::accent(),
                    underline: Stroke::new(1.0, palette::accent()),
                    ..Default::default()
                };
                job.append(text, 0.0, fmt);
            }
            Inline::Break => {
                let fmt = TextFormat {
                    font_id: FontId::proportional(size),
                    color: palette::ink(),
                    ..Default::default()
                };
                job.append("\n", 0.0, fmt);
            }
        }
    }

    job
}

fn links_in(inlines: &[Inline]) -> Vec<String> {
    inlines
        .iter()
        .filter_map(|i| match i {
            Inline::Link { url, .. } => Some(url.clone()),
            _ => None,
        })
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> &'static str {
        "# 导数定义\n\n\
         若函数 $f$ 在 $x_0$ 可导，则 **导数** 为：\n\n\
         $$ f'(x_0)=\\lim_{x\\to x_0}\\frac{f(x)-f(x_0)}{x-x_0} $$\n\n\
         - 前提：$f$ 在 $x_0$ 的邻域内有定义\n\
         - 常见错误：\n\
           - 忘记验证可导性\n\n\
         > 可导必连续，连续不一定可导。\n\n\
         ```rust\nlet d = 1;\n```\n\n\
         | 类型 | 说明 |\n| --- | --- |\n| 左导数 | 从左侧逼近 |\n\n\
         [链接](https://example.com)"
    }

    #[test]
    fn parses_blocks() {
        let blocks = parse(Parser::new_ext(sample(), parser_options()));
        assert!(matches!(blocks.first(), Some(Block::Heading(1, _))));
        assert!(blocks.iter().any(|b| matches!(b, Block::Math(_))), "应识别 $$ 公式");
        assert!(blocks.iter().any(|b| matches!(b, Block::List { .. })), "应识别列表");
        assert!(blocks.iter().any(|b| matches!(b, Block::Quote(_))), "应识别引用");
        assert!(blocks.iter().any(|b| matches!(b, Block::Code { .. })), "应识别代码块");
        assert!(blocks.iter().any(|b| matches!(b, Block::Table { .. })), "应识别表格");
        assert!(blocks.iter().any(|b| matches!(b, Block::Paragraph(v)
            if v.iter().any(|i| matches!(i, Inline::Link { .. })))));
    }

    #[test]
    fn inline_job_keeps_text_and_style() {
        let inlines = vec![
            Inline::Text {
                text: "普通".into(),
                bold: false,
                italic: false,
                strike: false,
            },
            Inline::Text {
                text: "加粗".into(),
                bold: true,
                italic: false,
                strike: false,
            },
            Inline::Code("x^2".into()),
            Inline::Math("\\int_0^1".into()),
        ];
        let job = build_job(&inlines, 15.0, 400.0, false);
        assert!(job.text.contains("普通"));
        assert!(job.text.contains("加粗"));
        assert_eq!(job.sections.len(), 4);
        assert_eq!(job.sections[1].format.color, palette::strong());
        assert_eq!(job.sections[2].format.background, palette::md_code_bg());
    }

    #[test]
    fn renders_without_panic() {
        egui::__run_test_ui(|ui| {
            ui.set_width(600.0);
            render(ui, sample(), &mut MathRenderer::new());
            render(ui, "", &mut MathRenderer::new());
            render(ui, "纯文字，没有 Markdown。", &mut MathRenderer::new());
        });
    }
}
