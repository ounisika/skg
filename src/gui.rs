//! M1：原生窗口（eframe/egui）——节点列表 + 详情 + 新增表单。
//!
//! 数据库访问放在后台线程：kuzu 连接和 embedding 调用（网络，~200ms）
//! 都不会卡住 UI。界面只通过 channel 收发消息。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use anyhow::Result;
use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Margin, RichText, Stroke};
use kuzu::{Connection, Database, SystemConfig};

use crate::db::{self, Edge, GraphNode};
use crate::export;
use crate::math::MathRenderer;
use crate::graph::GraphState;
use crate::embed::Embedder;
use crate::markdown::MarkdownView;
use crate::theme::{apply_theme, palette, rel_zh, type_palette, type_zh, NODE_TYPES, REL_TYPES};

const DB_PATH: &str = "./kg_db";
const MODEL_MARKER: &str = "kg_db/.embedding-model";

fn read_model_marker() -> Option<String> {
    std::fs::read_to_string(MODEL_MARKER)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn write_model_marker(label: &str) {
    let _ = std::fs::write(MODEL_MARKER, label);
}

// ---------- 小组件 ----------

/// 圆角标签，例如类型、关系。
fn chip(ui: &mut egui::Ui, text: &str, fg: Color32, bg: Color32) {
    egui::Frame::NONE
        .fill(bg)
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(fg));
        });
}

/// 左侧列表的一行：名称 + 类型/章节，选中时带浅色底和左侧强调条。
fn node_row(ui: &mut egui::Ui, node: &GraphNode, selected: bool) -> egui::Response {
    let width = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 50.0), egui::Sense::click());

    let bg = if selected {
        palette::accent_soft()
    } else if resp.hovered() {
        palette::hover()
    } else {
        Color32::TRANSPARENT
    };

    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, CornerRadius::same(8), bg);

    if selected {
        let bar = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 2.0, rect.top() + 11.0),
            egui::pos2(rect.left() + 5.0, rect.bottom() - 11.0),
        );
        painter.rect_filled(bar, CornerRadius::same(2), palette::accent());
    }

    let (type_fg, _) = type_palette(&node.node_type);
    let title_color = if selected { palette::accent() } else { palette::ink() };
    painter.text(
        egui::pos2(rect.left() + 14.0, rect.top() + 9.0),
        egui::Align2::LEFT_TOP,
        &node.name,
        FontId::proportional(14.5),
        title_color,
    );
    painter.text(
        egui::pos2(rect.left() + 14.0, rect.bottom() - 9.0),
        egui::Align2::LEFT_BOTTOM,
        type_zh(&node.node_type),
        FontId::proportional(10.5),
        type_fg,
    );
    if !node.chapter.is_empty() {
        painter.text(
            egui::pos2(rect.left() + 50.0, rect.bottom() - 9.0),
            egui::Align2::LEFT_BOTTOM,
            &node.chapter,
            FontId::proportional(10.5),
            palette::muted(),
        );
    }

    resp
}

// ---------- 后台线程协议 ----------

struct NodeInput {
    node_type: String,
    name: String,
    chapter: String,
    content: String,
    confidence: f64,
    exam_weight: i64,
}

enum Cmd {
    Reload,
    Upsert(NodeInput),
    Reembed(String),
    AddRel {
        from: String,
        rel: String,
        to: String,
    },
    ReembedAll,
    DeleteNode(String),
    Export,
    DeleteRel {
        from: String,
        rel: String,
        to: String,
    },
    Shutdown,
}

enum Evt {
    Data {
        nodes: Vec<GraphNode>,
        edges: Vec<Edge>,
    },
    Focus(String),
    Status(String),
    Error(String),
    Vector(String),
}

fn load_all(conn: &mut Connection) -> Result<(Vec<GraphNode>, Vec<Edge>)> {
    Ok((db::list_all_nodes(conn)?, db::list_all_edges(conn)?))
}

fn spawn_worker() -> (Sender<Cmd>, Receiver<Evt>, JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<Cmd>();
    let (evt_tx, evt_rx) = mpsc::channel::<Evt>();

    let handle = thread::spawn(move || {
        backup_db();

        let fail = |e: String| {
            let _ = evt_tx.send(Evt::Error(e));
        };
        // 关闭列压缩：kuzu 0.7.1 的浮点压缩（ALP/位打包）在异常中断后可能写坏元数据，
        // 导致读取时断言。知识库体量很小，明文存储没有性能问题。
        let config = SystemConfig::default().enable_compression(false);
        let db = match Database::new(DB_PATH, config) {
            Ok(db) => db,
            Err(err) => {
                fail(format!("打开 {DB_PATH} 失败：{err}\n（若 TUI 正开着，同一个库不能双开）"));
                return;
            }
        };
        let mut conn = match Connection::new(&db) {
            Ok(conn) => conn,
            Err(err) => {
                fail(format!("连接数据库失败：{err}"));
                return;
            }
        };
        if let Err(err) = db::ensure_schema(&mut conn) {
            fail(format!("初始化表结构失败：{err:#}"));
            return;
        }
        let embedder = Embedder::from_env();
        if let Some(old) = read_model_marker() {
            if old != embedder.describe() {
                let _ = evt_tx.send(Evt::Status(format!(
                    "向量模型已更换：{old} → {}，建议在主页点「重算全部向量」",
                    embedder.describe()
                )));
            }
        }
        let _ = evt_tx.send(Evt::Vector(embedder.describe()));

        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                Cmd::Shutdown => break,
                Cmd::Reload => match load_all(&mut conn) {
                    Ok((nodes, edges)) => {
                        let _ = evt_tx.send(Evt::Data { nodes, edges });
                    }
                    Err(err) => fail(format!("读取失败：{err:#}")),
                },
                Cmd::AddRel { from, rel, to } => {
                    match db::add_rel(&mut conn, &rel, &from, &to) {
                        Ok(()) => {
                            let _ = evt_tx.send(Evt::Status(format!(
                                "已连边：{from} -[{}]-> {to}",
                                rel_zh(&rel)
                            )));
                            match load_all(&mut conn) {
                                Ok((nodes, edges)) => {
                                    let _ = evt_tx.send(Evt::Data { nodes, edges });
                                }
                                Err(err) => fail(format!("连边后刷新失败：{err:#}")),
                            }
                        }
                        Err(err) => fail(format!("连边失败：{err:#}")),
                    }
                }
                Cmd::ReembedAll => {
                    let nodes = match db::list_all_nodes(&mut conn) {
                        Ok(nodes) => nodes,
                        Err(err) => {
                            fail(format!("读取节点失败：{err:#}"));
                            continue;
                        }
                    };
                    let total = nodes.len();
                    let mut done = 0;
                    let mut failure = None;
                    for node in &nodes {
                        let text =
                            format!("{} {} {}", node.name, node.chapter, node.content);
                        let saved = embedder.embed(&text).and_then(|emb| {
                            db::upsert_node(
                                &mut conn,
                                &node.node_type,
                                &node.name,
                                &node.chapter,
                                &node.content,
                                node.confidence,
                                node.exam_weight,
                                &emb,
                            )
                        });
                        match saved {
                            Ok(()) => {
                                done += 1;
                                if done % 5 == 0 || done == total {
                                    let _ = evt_tx.send(Evt::Status(format!(
                                        "重算向量 {done}/{total}…"
                                    )));
                                }
                            }
                            Err(err) => {
                                failure = Some(format!("重算失败（{}）：{err:#}", node.name));
                                break;
                            }
                        }
                    }
                    if let Some(err) = failure {
                        fail(err);
                    } else {
                        write_model_marker(&embedder.describe());
                        let _ = evt_tx.send(Evt::Status(format!(
                            "已重算 {done} 个节点的向量（{}）",
                            embedder.describe()
                        )));
                        if let Ok((nodes, edges)) = load_all(&mut conn) {
                            let _ = evt_tx.send(Evt::Data { nodes, edges });
                        }
                    }
                }
                Cmd::Export => {
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let path = format!("exports/kg-{stamp}.json");
                    match export::export(&mut conn, Path::new(&path)) {
                        Ok(n) => {
                            let _ = evt_tx
                                .send(Evt::Status(format!("已导出 {n} 个节点到 {path}")));
                        }
                        Err(err) => fail(format!("导出失败：{err:#}")),
                    }
                }
                Cmd::DeleteNode(name) => {
                    match db::delete_node(&mut conn, &name) {
                        Ok(()) => {
                            let _ = evt_tx.send(Evt::Status(format!("已删除：{name}")));
                            match load_all(&mut conn) {
                                Ok((nodes, edges)) => {
                                    let _ = evt_tx.send(Evt::Data { nodes, edges });
                                }
                                Err(err) => fail(format!("删除后刷新失败：{err:#}")),
                            }
                        }
                        Err(err) => fail(format!("删除失败：{err:#}")),
                    }
                }
                Cmd::DeleteRel { from, rel, to } => {
                    match db::delete_rel(&mut conn, &rel, &from, &to) {
                        Ok(()) => {
                            let _ = evt_tx.send(Evt::Status(format!(
                                "已删除关系：{from} -[{}]-> {to}",
                                rel_zh(&rel)
                            )));
                            match load_all(&mut conn) {
                                Ok((nodes, edges)) => {
                                    let _ = evt_tx.send(Evt::Data { nodes, edges });
                                }
                                Err(err) => fail(format!("删除关系后刷新失败：{err:#}")),
                            }
                        }
                        Err(err) => fail(format!("删除关系失败：{err:#}")),
                    }
                }
                Cmd::Reembed(name) => {
                    let node = db::list_all_nodes(&mut conn)
                        .ok()
                        .and_then(|nodes| nodes.into_iter().find(|n| n.name == name));
                    match node {
                        Some(node) => {
                            let text = format!("{} {} {}", node.name, node.chapter, node.content);
                            let saved = embedder.embed(&text).and_then(|emb| {
                                db::upsert_node(
                                    &mut conn,
                                    &node.node_type,
                                    &node.name,
                                    &node.chapter,
                                    &node.content,
                                    node.confidence,
                                    node.exam_weight,
                                    &emb,
                                )
                            });
                            match saved {
                                Ok(()) => {
                                    write_model_marker(&embedder.describe());
                                    let _ = evt_tx.send(Evt::Status(format!(
                                        "已重算向量：{}（{}）",
                                        node.name,
                                        embedder.describe()
                                    )));
                                    if let Ok((nodes, edges)) = load_all(&mut conn) {
                                        let _ = evt_tx.send(Evt::Data { nodes, edges });
                                    }
                                }
                                Err(err) => fail(format!("重算向量失败：{err:#}")),
                            }
                        }
                        None => fail(format!("节点不存在：{name}")),
                    }
                }
                Cmd::Upsert(input) => {
                    let text = format!("{} {} {}", input.name, input.chapter, input.content);
                    let saved = embedder.embed(&text).and_then(|emb| {
                        db::upsert_node(
                            &mut conn,
                            &input.node_type,
                            &input.name,
                            &input.chapter,
                            &input.content,
                            input.confidence,
                            input.exam_weight,
                            &emb,
                        )
                    });
                    match saved {
                        Ok(()) => {
                            write_model_marker(&embedder.describe());
                            let _ = evt_tx.send(Evt::Status(format!("已保存：{}", input.name)));
                            match load_all(&mut conn) {
                                Ok((nodes, edges)) => {
                                    let _ = evt_tx.send(Evt::Data { nodes, edges });
                                    let _ = evt_tx.send(Evt::Focus(input.name));
                                }
                                Err(err) => fail(format!("保存后刷新失败：{err:#}")),
                            }
                        }
                        Err(err) => fail(format!("保存失败：{err:#}")),
                    }
                }
            }
        }
    });

    (cmd_tx, evt_rx, handle)
}

// ---------- 字体 ----------

/// 找一个含中日韩字形的 TTF/TTC。按「体积小、质量好」的顺序尝试，
/// 并用 ttf-parser 检查「考/数」真的存在，避免选到没有汉字的字体。
pub fn pick_cjk_font() -> Option<(&'static str, Vec<u8>, u32)> {
    let mut candidates: Vec<(&'static str, PathBuf, u32)> = vec![
        (
            "Hiragino Sans GB",
            PathBuf::from("/System/Library/Fonts/Hiragino Sans GB.ttc"),
            0,
        ),
        (
            "Hiragino Sans GB W6",
            PathBuf::from("/System/Library/Fonts/Hiragino Sans GB.ttc"),
            1,
        ),
    ];
    if let Some(p) = find_pingfang() {
        candidates.push(("PingFang SC", p, 3));
    }
    candidates.push((
        "Heiti SC",
        PathBuf::from("/System/Library/Fonts/STHeiti Light.ttc"),
        1,
    ));
    candidates.push((
        "Arial Unicode",
        PathBuf::from("/System/Library/Fonts/Supplemental/Arial Unicode.ttf"),
        0,
    ));

    for (label, path, index) in candidates {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(face) = ttf_parser::Face::parse(&bytes, index) else {
            continue;
        };
        if face.glyph_index('考').is_some() && face.glyph_index('数').is_some() {
            return Some((label, bytes, index));
        }
    }
    None
}

/// PingFang 在 macOS 上被放在 AssetsV2 的字体资源包里，路径带哈希，需要找一下。
fn find_pingfang() -> Option<PathBuf> {
    let entries = std::fs::read_dir("/System/Library/AssetsV2").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("com_apple_MobileAsset_Font") {
            continue;
        }
        let Ok(sub) = std::fs::read_dir(entry.path()) else {
            continue;
        };
        for s in sub.flatten() {
            let p = s.path().join("AssetData/PingFang.ttc");
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn install_fonts(ctx: &egui::Context) -> Option<String> {
    let mut fonts = egui::FontDefinitions::default();
    let (label, bytes, index) = pick_cjk_font()?;

    let mut data = egui::FontData::from_owned(bytes);
    data.index = index;
    let name = "cjk".to_owned();
    fonts.font_data.insert(name.clone(), std::sync::Arc::new(data));

    // 追加为回退字体：拉丁字符仍用 egui 自带字体，汉字走 CJK
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push(name.clone());
    fonts
        .families
        .entry(egui::FontFamily::Monospace)
        .or_default()
        .push(name);

    ctx.set_fonts(fonts);
    Some(label.to_string())
}

// ---------- 界面状态 ----------

struct RelForm {
    rel_idx: usize,
    target_name: String,
}

struct FormState {
    editing: bool,
    name: String,
    chapter: String,
    content: String,
    confidence: f64,
    weight: i64,
    type_idx: usize,
    error: Option<String>,
    focused_once: bool,
}

impl FormState {
    fn new() -> Self {
        Self {
            editing: false,
            name: String::new(),
            chapter: String::new(),
            content: String::new(),
            confidence: 0.8,
            weight: 3,
            type_idx: 0,
            error: None,
            focused_once: false,
        }
    }

    fn from_node(node: &GraphNode) -> Self {
        Self {
            editing: true,
            name: node.name.clone(),
            chapter: node.chapter.clone(),
            content: node.content.clone(),
            confidence: node.confidence,
            weight: node.exam_weight,
            type_idx: NODE_TYPES
                .iter()
                .position(|(key, _)| *key == node.node_type)
                .unwrap_or(0),
            error: None,
            focused_once: true,
        }
    }
}

pub struct KnowledgeApp {
    tx: Sender<Cmd>,
    rx: Receiver<Evt>,
    worker: Option<JoinHandle<()>>,
    nodes: Vec<GraphNode>,
    edges: Vec<Edge>,
    selected: Option<String>,
    search: String,
    show_source: bool,
    form: Option<FormState>,
    rel_form: Option<RelForm>,
    confirm_delete: bool,
    status: String,
    status_error: bool,
    vector: String,
    font_label: String,
    pending_focus: Option<String>,
    graph: GraphState,
    md: MarkdownView,
    similar: Vec<(String, String, f64)>,
    similar_for: Option<String>,
    math: MathRenderer,
}

impl KnowledgeApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let font_label = install_fonts(&cc.egui_ctx)
            .unwrap_or_else(|| "未找到中文字体（中文会显示方块）".to_string());
        let _glass = setup_glass(cc);
        apply_theme(&cc.egui_ctx);

        let (tx, rx, worker) = spawn_worker();
        let _ = tx.send(Cmd::Reload);
        Self {
            tx,
            rx,
            worker: Some(worker),
            nodes: Vec::new(),
            edges: Vec::new(),
            selected: None,
            search: String::new(),
            show_source: false,
            form: None,
            rel_form: None,
            confirm_delete: false,
            status: "正在载入…".to_string(),
            status_error: false,
            vector: "…".to_string(),
            font_label,
            pending_focus: None,
            graph: GraphState::default(),
            md: MarkdownView::new(),
            similar: Vec::new(),
            similar_for: None,
            math: MathRenderer::new(),
        }
    }

    fn drain_events(&mut self) {
        while let Ok(evt) = self.rx.try_recv() {
            match evt {
                Evt::Data { nodes, edges } => {
                    self.nodes = nodes;
                    self.edges = edges;
                    if let Some(name) = self.pending_focus.take() {
                        self.selected = Some(name);
                    }
                    let still_exists = self
                        .selected
                        .as_ref()
                        .is_some_and(|s| self.nodes.iter().any(|n| &n.name == s));
                    if !still_exists {
                        // 没有选中项 = 停在图谱主页
                        self.selected = None;
                    }
                    self.graph.relayout(&self.nodes, &self.edges);
                    self.similar_for = None;
                }
                Evt::Focus(name) => {
                    // 保存后 worker 先发 Data 再发 Focus，这里立即选中；
                    // 若 Data 还没到，先记下来等下一轮 Data 应用。
                    if self.nodes.iter().any(|n| n.name == name) {
                        self.selected = Some(name);
                    } else {
                        self.pending_focus = Some(name);
                    }
                }
                Evt::Status(msg) => {
                    self.status = msg;
                    self.status_error = false;
                }
                Evt::Error(msg) => {
                    self.status = msg;
                    self.status_error = true;
                }
                Evt::Vector(v) => self.vector = v,
            }
        }
    }

    fn selected_node(&self) -> Option<&GraphNode> {
        let name = self.selected.as_ref()?;
        self.nodes.iter().find(|n| &n.name == name)
    }

    /// 用内存里的向量算最近邻（点积即余弦，向量都已归一化）。
    fn ensure_similar(&mut self, name: &str) {
        if self.similar_for.as_deref() == Some(name) {
            return;
        }
        let Some(node) = self.nodes.iter().find(|n| n.name == name) else {
            return;
        };
        let mut list: Vec<(String, String, f64)> = self
            .nodes
            .iter()
            .filter(|n| n.name != name)
            .map(|n| {
                let sim = node
                    .embedding
                    .iter()
                    .zip(&n.embedding)
                    .map(|(a, b)| (*a as f64) * (*b as f64))
                    .sum::<f64>();
                (n.name.clone(), n.node_type.clone(), sim)
            })
            .filter(|(_, _, sim)| *sim > 0.05)
            .collect();
        list.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        list.truncate(5);
        self.similar = list;
        self.similar_for = Some(name.to_string());
    }

    fn open_form(&mut self) {
        if self.form.is_none() {
            self.rel_form = None;
            self.confirm_delete = false;
            self.form = Some(FormState::new());
        }
    }

    fn open_edit(&mut self) {
        let Some(node) = self.selected_node().cloned() else {
            return;
        };
        self.rel_form = None;
        self.confirm_delete = false;
        self.form = Some(FormState::from_node(&node));
    }

    fn save_form(&mut self) {
        let Some(form) = self.form.as_ref() else {
            return;
        };
        let name = form.name.trim().to_string();
        if name.is_empty() {
            if let Some(f) = self.form.as_mut() {
                f.error = Some("名称不能为空".to_string());
            }
            return;
        }
        let input = NodeInput {
            node_type: NODE_TYPES[form.type_idx].0.to_string(),
            name: name.clone(),
            chapter: form.chapter.trim().to_string(),
            content: form.content.trim().to_string(),
            confidence: form.confidence.clamp(0.0, 1.0),
            exam_weight: form.weight.max(0),
        };
        if self.tx.send(Cmd::Upsert(input)).is_err() {
            self.status = "后台线程已退出".to_string();
            self.status_error = true;
            return;
        }
        self.form = None;
        self.status = format!("正在生成向量并保存：{name} …");
        self.status_error = false;
    }
}

impl KnowledgeApp {
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::NONE
            .fill(palette::surface())
            .inner_margin(Margin::symmetric(18, 12));
        egui::Panel::top("top").frame(frame).show(ui, |ui| {
            #[cfg(target_os = "macos")]
            {
                let bar = egui::Rect::from_min_size(
                    ui.max_rect().left_top(),
                    egui::vec2(ui.max_rect().width(), 24.0),
                );
                let drag = ui.interact(
                    bar,
                    ui.scope_id().with("titlebar_drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.dragged() {
                    ui.ctx()
                        .send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
                ui.add_space(24.0);
            }

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("考研数学")
                            .size(19.0)
                            .strong()
                            .color(palette::ink()),
                    );
                    ui.label(RichText::new("知识库 · 复盘").size(11.0).color(palette::muted()));
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let add = egui::Button::new(
                        RichText::new("＋ 新增").size(13.5).color(Color32::WHITE),
                    )
                    .fill(palette::accent())
                    .corner_radius(CornerRadius::same(8))
                    .min_size(egui::vec2(86.0, 30.0));
                    if ui.add(add).clicked() {
                        self.open_form();
                    }
                    ui.add_space(12.0);

                    let real = !self.vector.contains("占位");
                    let dot = if real { palette::ok() } else { palette::type_problem() };
                    ui.label(
                        RichText::new(format!("● {}", self.vector))
                            .size(11.0)
                            .color(dot),
                    );
                });
            });
        });
    }

    fn side_panel(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::NONE
            .fill(palette::surface())
            .inner_margin(Margin::symmetric(14, 14));
        egui::Panel::left("node_list")
            .resizable(true)
            .default_size(300.0)
            .frame(frame)
            .show(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("搜索名称 / 章节")
                        .desired_width(f32::INFINITY),
                );
                ui.add_space(10.0);

                let needle = self.search.to_lowercase();
                let visible: Vec<usize> = self
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        needle.is_empty()
                            || n.name.to_lowercase().contains(&needle)
                            || n.chapter.to_lowercase().contains(&needle)
                    })
                    .map(|(i, _)| i)
                    .collect();

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{} 个节点", visible.len()))
                            .size(11.0)
                            .color(palette::muted()),
                    );
                    if !self.search.is_empty() {
                        ui.label(RichText::new("· 筛选中").size(11.0).color(palette::accent()));
                    }
                });
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.nodes.is_empty() {
                            ui.add_space(48.0);
                            ui.vertical_centered(|ui| {
                                ui.label(RichText::new("＋").size(38.0).color(palette::hairline()));
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("还没有节点").size(14.0).color(palette::muted()),
                                );
                                ui.label(
                                    RichText::new("先记录第一个知识点")
                                        .size(11.5)
                                        .color(palette::muted()),
                                );
                                ui.add_space(12.0);
                                let btn = egui::Button::new(
                                    RichText::new("新增知识点").size(13.0).color(palette::accent()),
                                )
                                .fill(palette::accent_soft())
                                .corner_radius(CornerRadius::same(8));
                                if ui.add(btn).clicked() {
                                    self.open_form();
                                }
                            });
                            return;
                        }
                        if visible.is_empty() {
                            ui.add_space(24.0);
                            ui.label(
                                RichText::new("没有匹配的节点").size(12.5).color(palette::muted()),
                            );
                            return;
                        }

                        for (k, &i) in visible.iter().enumerate() {
                            let node = &self.nodes[i];
                            let is_sel = self.selected.as_deref() == Some(node.name.as_str());
                            if node_row(ui, node, is_sel).clicked() {
                                self.rel_form = None;
                                self.confirm_delete = false;
                                self.selected = if is_sel {
                                    None
                                } else {
                                    Some(node.name.clone())
                                };
                            }
                            if k + 1 < visible.len() {
                                ui.add_space(2.0);
                            }
                        }
                    });
            });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        if self.form.is_some() {
            self.inline_form(ui);
            return;
        }
        if self.selected.is_none() {
            self.home(ui);
            return;
        }
        self.detail(ui);
    }

    /// 图谱主页：默认视图，点击节点进入详情。
    fn home(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette::bg()))
            .show(ui, |ui| {
                if self.nodes.is_empty() {
                    ui.add_space(80.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("知识图谱").size(22.0).strong().color(palette::ink()),
                        );
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("还没有节点，先记录第一个知识点")
                                .size(12.5)
                                .color(palette::muted()),
                        );
                        ui.add_space(14.0);
                        let btn = egui::Button::new(
                            RichText::new("新增知识点").size(13.0).color(Color32::WHITE),
                        )
                        .fill(palette::accent())
                        .corner_radius(CornerRadius::same(8))
                        .min_size(egui::vec2(120.0, 34.0));
                        if ui.add(btn).clicked() {
                            self.open_form();
                        }
                    });
                    return;
                }

                let chapters: Vec<String> = {
                    let mut list: Vec<String> = self
                        .nodes
                        .iter()
                        .filter(|n| !n.chapter.is_empty())
                        .map(|n| n.chapter.clone())
                        .collect();
                    list.sort();
                    list.dedup();
                    list
                };
                let visible_nodes = self
                    .nodes
                    .iter()
                    .filter(|n| self.graph.is_visible(n))
                    .count();
                let visible_edges = self
                    .edges
                    .iter()
                    .filter(|e| {
                        let from = self.nodes.iter().find(|n| n.name == e.from);
                        let to = self.nodes.iter().find(|n| n.name == e.to);
                        match (from, to) {
                            (Some(from), Some(to)) => {
                                self.graph.is_visible(from) && self.graph.is_visible(to)
                            }
                            _ => false,
                        }
                    })
                    .count();

                egui::Frame::NONE
                    .inner_margin(Margin::symmetric(24, 14))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("知识图谱")
                                    .size(20.0)
                                    .strong()
                                    .color(palette::ink()),
                            );
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format!(
                                    "{} / {} 个节点 · {} 条关系",
                                    visible_nodes,
                                    self.nodes.len(),
                                    visible_edges
                                ))
                                .size(11.5)
                                .color(palette::muted()),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .small_button("导出")
                                        .on_hover_text("导出为 JSON（含向量），可用于备份/迁移")
                                        .clicked()
                                        && self.tx.send(Cmd::Export).is_ok()
                                    {
                                        self.status = "正在导出…".to_string();
                                        self.status_error = false;
                                    }
                                    ui.add_space(6.0);
                                    if ui
                                        .small_button("重算全部向量")
                                        .on_hover_text("按当前模型重新生成所有节点的向量")
                                        .clicked()
                                        && self.tx.send(Cmd::ReembedAll).is_ok()
                                    {
                                        self.status = "正在重算全部向量…".to_string();
                                        self.status_error = false;
                                    }
                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new("拖动平移 · 双指缩放 · 双击复位 · 点击节点查看")
                                            .size(10.5)
                                            .color(palette::muted()),
                                    );
                                },
                            );
                        });

                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new("类型").size(10.5).color(palette::muted()),
                            );
                            for (key, zh) in NODE_TYPES {
                                let hidden = self.graph.hidden(key);
                                let (fg, bg) = type_palette(key);
                                let text = RichText::new(zh)
                                    .size(11.0)
                                    .color(if hidden { palette::muted() } else { fg });
                                let btn = egui::Button::new(text)
                                    .fill(if hidden {
                                        Color32::TRANSPARENT
                                    } else {
                                        bg
                                    })
                                    .stroke(Stroke::new(
                                        1.0,
                                        if hidden { palette::hairline() } else { fg },
                                    ))
                                    .corner_radius(CornerRadius::same(7))
                                    .min_size(egui::vec2(40.0, 22.0));
                                if ui.add(btn).clicked() {
                                    self.graph.toggle_type(key);
                                }
                            }

                            ui.add_space(14.0);
                            ui.label(
                                RichText::new("章节").size(10.5).color(palette::muted()),
                            );
                            let current =
                                self.graph.chapter_filter().map(|s| s.to_string());
                            egui::ComboBox::from_id_salt("chapter_filter")
                                .selected_text(
                                    current.clone().unwrap_or_else(|| "全部章节".to_string()),
                                )
                                .width(150.0)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(current.is_none(), "全部章节")
                                        .clicked()
                                    {
                                        self.graph.set_chapter_filter(None);
                                    }
                                    for chapter in &chapters {
                                        let selected =
                                            current.as_deref() == Some(chapter.as_str());
                                        if ui.selectable_label(selected, chapter).clicked() {
                                            self.graph
                                                .set_chapter_filter(Some(chapter.clone()));
                                        }
                                    }
                                });
                        });
                    });

                if visible_nodes == 0 {
                    ui.add_space(60.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("当前过滤条件下没有节点")
                                .size(12.5)
                                .color(palette::muted()),
                        );
                        ui.add_space(10.0);
                        if ui.button("重置过滤").clicked() {
                            self.graph.reset_filters();
                        }
                    });
                } else if let Some(name) = self.graph.draw(ui, &self.nodes, &self.edges) {
                    self.rel_form = None;
                    self.confirm_delete = false;
                    self.selected = Some(name);
                }
            });
    }

    fn detail(&mut self, ui: &mut egui::Ui) {
        let Some(node) = self.selected_node().cloned() else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space(64.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("在左侧选择一个知识点")
                            .size(13.0)
                            .color(palette::muted()),
                    );
                });
            });
            return;
        };

        self.ensure_similar(&node.name);
        let mut jump: Option<String> = None;
        let mut delete_rel: Option<(String, String, String)> = None;
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .inner_margin(Margin::symmetric(28, 18))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());

                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&node.name)
                                        .size(26.0)
                                        .strong()
                                        .color(palette::ink()),
                                );
                                ui.add_space(8.0);
                                let (fg, bg) = type_palette(&node.node_type);
                                chip(ui, type_zh(&node.node_type), fg, bg);

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.small_button("编辑").clicked() {
                                            self.open_edit();
                                        }
                                        if ui
                                            .small_button(
                                                RichText::new("删除").color(palette::danger()),
                                            )
                                            .clicked()
                                        {
                                            self.confirm_delete = true;
                                        }
                                        if ui.small_button("＋ 关系").clicked() {
                                            if self.nodes.len() < 2 {
                                                self.status =
                                                    "至少需要两个节点才能连边".to_string();
                                                self.status_error = true;
                                            } else {
                                                self.rel_form = Some(RelForm {
                                                    rel_idx: 0,
                                                    target_name: String::new(),
                                                });
                                            }
                                        }
                                        if ui.small_button("重算向量").clicked() {
                                            if self.tx.send(Cmd::Reembed(node.name.clone())).is_ok() {
                                                self.status = format!("正在重算向量：{} …", node.name);
                                                self.status_error = false;
                                            } else {
                                                self.status = "后台线程已退出".to_string();
                                                self.status_error = true;
                                            }
                                        }
                                        let label =
                                            if self.show_source { "预览" } else { "原文" };
                                        if ui.small_button(label).clicked() {
                                            self.show_source = !self.show_source;
                                        }
                                        if ui.small_button("← 图谱").clicked() {
                                            self.rel_form = None;
                                            self.confirm_delete = false;
                                            self.selected = None;
                                        }
                                    },
                                );
                            });
                            ui.add_space(6.0);

                            ui.horizontal_wrapped(|ui| {
                                meta_pair(
                                    ui,
                                    "章节",
                                    if node.chapter.is_empty() {
                                        "—"
                                    } else {
                                        node.chapter.as_str()
                                    },
                                );
                                meta_pair(ui, "考频", &node.exam_weight.to_string());
                                meta_pair(ui, "置信度", &format!("{:.2}", node.confidence));
                            });
                            ui.add_space(16.0);

                            if self.confirm_delete {
                                let mut do_delete = false;
                                let mut cancel = false;
                                egui::Frame::NONE
                                    .fill(palette::type_pitfall_bg())
                                    .stroke(Stroke::new(1.0, palette::type_pitfall()))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::same(14))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(format!(
                                                    "删除「{}」及其所有关系？",
                                                    node.name
                                                ))
                                                .size(13.0)
                                                .color(palette::danger()),
                                            );
                                            ui.with_layout(
                                                egui::Layout::right_to_left(
                                                    egui::Align::Center,
                                                ),
                                                |ui| {
                                                    if ui.button("取消").clicked() {
                                                        cancel = true;
                                                    }
                                                    let btn = egui::Button::new(
                                                        RichText::new("确认删除")
                                                            .color(Color32::WHITE),
                                                    )
                                                    .fill(palette::danger())
                                                    .corner_radius(CornerRadius::same(7));
                                                    if ui.add(btn).clicked() {
                                                        do_delete = true;
                                                    }
                                                },
                                            );
                                        });
                                    });
                                ui.add_space(14.0);

                                if do_delete {
                                    if self.tx.send(Cmd::DeleteNode(node.name.clone())).is_ok() {
                                        self.status =
                                            format!("正在删除：{} …", node.name);
                                        self.status_error = false;
                                    }
                                    self.confirm_delete = false;
                                }
                                if cancel {
                                    self.confirm_delete = false;
                                }
                            }

                            if let Some(rel_form) = self.rel_form.as_mut() {
                                let others: Vec<String> = self
                                    .nodes
                                    .iter()
                                    .filter(|n| n.name != node.name)
                                    .map(|n| n.name.clone())
                                    .collect();
                                if rel_form.target_name.is_empty()
                                    || !others.contains(&rel_form.target_name)
                                {
                                    rel_form.target_name =
                                        others.first().cloned().unwrap_or_default();
                                }

                                let mut rel_save = false;
                                let mut rel_cancel = false;
                                egui::Frame::NONE
                                    .fill(palette::surface_soft())
                                    .stroke(Stroke::new(1.0, palette::hairline()))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::same(14))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("关系")
                                                    .size(11.5)
                                                    .color(palette::muted()),
                                            );
                                            egui::ComboBox::from_id_salt("rel_type")
                                                .selected_text(rel_zh(REL_TYPES[rel_form.rel_idx].0))
                                                .show_ui(ui, |ui| {
                                                    for (i, (_, zh)) in
                                                        REL_TYPES.iter().enumerate()
                                                    {
                                                        ui.selectable_value(
                                                            &mut rel_form.rel_idx,
                                                            i,
                                                            *zh,
                                                        );
                                                    }
                                                });
                                            ui.add_space(12.0);
                                            ui.label(
                                                RichText::new("目标")
                                                    .size(11.5)
                                                    .color(palette::muted()),
                                            );
                                            egui::ComboBox::from_id_salt("rel_target")
                                                .selected_text(rel_form.target_name.clone())
                                                .show_ui(ui, |ui| {
                                                    for name in &others {
                                                        ui.selectable_value(
                                                            &mut rel_form.target_name,
                                                            name.clone(),
                                                            name,
                                                        );
                                                    }
                                                });
                                            ui.add_space(12.0);
                                            let save = egui::Button::new(
                                                RichText::new("保存")
                                                    .size(12.5)
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(palette::accent())
                                            .corner_radius(CornerRadius::same(7));
                                            if ui.add(save).clicked() {
                                                rel_save = true;
                                            }
                                            if ui.button("取消").clicked() {
                                                rel_cancel = true;
                                            }
                                            ui.add_space(8.0);
                                            ui.label(
                                                RichText::new(format!(
                                                    "{} → {}",
                                                    node.name, rel_form.target_name
                                                ))
                                                .size(10.5)
                                                .color(palette::muted()),
                                            );
                                        });
                                    });

                                if rel_save {
                                    let rel = REL_TYPES[rel_form.rel_idx].0.to_string();
                                    let to = rel_form.target_name.clone();
                                    if self
                                        .tx
                                        .send(Cmd::AddRel {
                                            from: node.name.clone(),
                                            rel,
                                            to,
                                        })
                                        .is_ok()
                                    {
                                        self.status = "正在连边…".to_string();
                                        self.status_error = false;
                                    }
                                    self.rel_form = None;
                                }
                                if rel_cancel {
                                    self.rel_form = None;
                                }
                                ui.add_space(14.0);
                            }

                            egui::Frame::NONE
                                .fill(palette::surface())
                                .stroke(Stroke::new(1.0, palette::hairline()))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(Margin::same(16))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new("内容").size(11.0).color(palette::muted()),
                                    );
                                    ui.add_space(8.0);
                                    if node.content.is_empty() {
                                        ui.label(
                                            RichText::new("（未填写）")
                                                .size(13.0)
                                                .color(palette::muted()),
                                        );
                                    } else if self.show_source {
                                        ui.label(
                                            RichText::new(node.content.as_str())
                                                .monospace()
                                                .size(13.0)
                                                .color(palette::ink()),
                                        );
                                    } else {
                                        self.md.render(ui, &node.content, &mut self.math);
                                    }
                                });

                            ui.add_space(22.0);
                            self.relations_section(
                                ui,
                                &node.name,
                                &mut jump,
                                &mut delete_rel,
                            );

                            ui.add_space(20.0);
                            ui.separator();
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new("相似知识点")
                                    .size(11.0)
                                    .color(palette::muted()),
                            );
                            ui.add_space(6.0);
                            if self.similar.is_empty() {
                                ui.label(
                                    RichText::new("没有足够相似的节点")
                                        .size(12.0)
                                        .color(palette::muted()),
                                );
                            } else {
                                for (name, ty, sim) in &self.similar {
                                    ui.horizontal(|ui| {
                                        let (fg, _) = type_palette(ty);
                                        let (dot, _) = ui.allocate_exact_size(
                                            egui::vec2(8.0, 8.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(dot.center(), 3.0, fg);
                                        if ui
                                            .link(
                                                RichText::new(name)
                                                    .size(13.5)
                                                    .color(palette::accent()),
                                            )
                                            .clicked()
                                        {
                                            jump = Some(name.clone());
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(
                                                egui::Align::Center,
                                            ),
                                            |ui| {
                                                ui.label(
                                                    RichText::new(format!("{sim:.2}"))
                                                        .size(10.5)
                                                        .color(palette::muted()),
                                                );
                                            },
                                        );
                                    });
                                }
                            }
                        });
                });
        });

        if let Some(name) = jump {
            self.selected = Some(name);
        }
        if let Some((from, rel, to)) = delete_rel {
            if self
                .tx
                .send(Cmd::DeleteRel { from, rel, to })
                .is_ok()
            {
                self.status = "正在删除关系…".to_string();
                self.status_error = false;
            }
        }
    }

    fn relations_section(
        &self,
        ui: &mut egui::Ui,
        name: &str,
        jump: &mut Option<String>,
        delete: &mut Option<(String, String, String)>,
    ) {
        let outs: Vec<&Edge> = self.edges.iter().filter(|e| e.from == name).collect();
        let ins: Vec<&Edge> = self.edges.iter().filter(|e| e.to == name).collect();

        ui.label(
            RichText::new(format!("关系 · {}", outs.len() + ins.len()))
                .size(11.0)
                .color(palette::muted()),
        );
        ui.add_space(8.0);

        if outs.is_empty() && ins.is_empty() {
            ui.label(
                RichText::new("还没有关系（后续版本可在界面里连边）")
                    .size(12.5)
                    .color(palette::muted()),
            );
            return;
        }

        for e in &outs {
            ui.horizontal(|ui| {
                chip(ui, rel_zh(&e.rel), palette::type_concept(), palette::type_concept_bg());
                ui.label(RichText::new("→").size(12.0).color(palette::muted()));
                if ui
                    .link(RichText::new(&e.to).size(14.0).color(palette::accent()))
                    .clicked()
                {
                    *jump = Some(e.to.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("×")
                        .on_hover_text("删除这条关系")
                        .clicked()
                    {
                        *delete = Some((name.to_string(), e.rel.clone(), e.to.clone()));
                    }
                });
            });
            ui.add_space(4.0);
        }
        for e in &ins {
            ui.horizontal(|ui| {
                chip(ui, rel_zh(&e.rel), palette::type_formula(), palette::type_formula_bg());
                ui.label(RichText::new("←").size(12.0).color(palette::muted()));
                if ui
                    .link(RichText::new(&e.from).size(14.0).color(palette::accent()))
                    .clicked()
                {
                    *jump = Some(e.from.clone());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .small_button("×")
                        .on_hover_text("删除这条关系")
                        .clicked()
                    {
                        *delete = Some((e.from.clone(), e.rel.clone(), name.to_string()));
                    }
                });
            });
            ui.add_space(4.0);
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let frame = egui::Frame::NONE
            .fill(palette::surface())
            .inner_margin(Margin::symmetric(18, 6));
        egui::Panel::bottom("status").frame(frame).show(ui, |ui| {
            ui.horizontal(|ui| {
                let color = if self.status_error {
                    palette::danger()
                } else {
                    palette::muted()
                };
                ui.label(RichText::new(self.status.as_str()).size(11.5).color(color));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("a 新增 · 字体 {}", self.font_label))
                            .size(10.5)
                            .color(palette::muted()),
                    );
                });
            });
        });
    }

    /// 新增/更新表单作为右侧主区域的一种模式，而不是盖在内容上的浮窗。
    fn inline_form(&mut self, ui: &mut egui::Ui) {
        let mut save = false;
        let mut cancel = false;

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Frame::NONE
                        .inner_margin(Margin::symmetric(28, 18))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());

                            if let Some(form) = self.form.as_mut() {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(if form.editing {
                                            "编辑节点"
                                        } else {
                                            "新增节点"
                                        })
                                        .size(24.0)
                                        .strong()
                                        .color(palette::ink()),
                                    );
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(if form.editing {
                                            "名称是主键，改名请删除后重建"
                                        } else {
                                            "同名节点会被覆盖更新"
                                        })
                                        .size(11.5)
                                        .color(palette::muted()),
                                    );
                                });
                                ui.add_space(14.0);

                                egui::Frame::NONE
                                    .fill(palette::surface())
                                    .stroke(Stroke::new(1.0, palette::hairline()))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::same(20))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());

                                        ui.label(
                                            RichText::new("名称").size(11.5).color(palette::muted()),
                                        );
                                        let resp = ui.add_enabled(
                                            !form.editing,
                                            egui::TextEdit::singleline(&mut form.name)
                                                .hint_text("例如：导数定义")
                                                .desired_width(f32::INFINITY),
                                        );
                                        if !form.editing && !form.focused_once {
                                            resp.request_focus();
                                            form.focused_once = true;
                                        }
                                        ui.add_space(14.0);

                                        ui.columns(2, |cols| {
                                            cols[0].label(
                                                RichText::new("类型")
                                                    .size(11.5)
                                                    .color(palette::muted()),
                                            );
                                            egui::ComboBox::from_id_salt("type_combo")
                                                .selected_text(NODE_TYPES[form.type_idx].1)
                                                .show_ui(&mut cols[0], |ui| {
                                                    for (i, (_, zh)) in
                                                        NODE_TYPES.iter().enumerate()
                                                    {
                                                        ui.selectable_value(
                                                            &mut form.type_idx,
                                                            i,
                                                            *zh,
                                                        );
                                                    }
                                                });

                                            cols[1].label(
                                                RichText::new("章节")
                                                    .size(11.5)
                                                    .color(palette::muted()),
                                            );
                                            cols[1].add(
                                                egui::TextEdit::singleline(&mut form.chapter)
                                                    .hint_text("高数 / 线代 / 概率")
                                                    .desired_width(f32::INFINITY),
                                            );
                                        });
                                        ui.add_space(14.0);

                                        ui.label(
                                            RichText::new("内容").size(11.5).color(palette::muted()),
                                        );
                                        ui.add(
                                            egui::TextEdit::multiline(&mut form.content)
                                                .hint_text(
                                                    "支持 Markdown：**粗体**、`代码`、- 列表、$公式$",
                                                )
                                                .desired_rows(10)
                                                .desired_width(f32::INFINITY),
                                        );
                                        ui.add_space(14.0);

                                        ui.columns(2, |cols| {
                                            cols[0].label(
                                                RichText::new("置信度")
                                                    .size(11.5)
                                                    .color(palette::muted()),
                                            );
                                            cols[0].add(
                                                egui::DragValue::new(&mut form.confidence)
                                                    .range(0.0..=1.0)
                                                    .speed(0.01),
                                            );

                                            cols[1].label(
                                                RichText::new("考频")
                                                    .size(11.5)
                                                    .color(palette::muted()),
                                            );
                                            cols[1].add(
                                                egui::DragValue::new(&mut form.weight)
                                                    .range(0..=10),
                                            );
                                        });

                                        if let Some(err) = &form.error {
                                            ui.add_space(8.0);
                                            ui.colored_label(
                                                palette::danger(),
                                                RichText::new(err.as_str()).size(12.0),
                                            );
                                        }
                                    });

                                ui.add_space(14.0);
                                ui.horizontal(|ui| {
                                    let save_btn = egui::Button::new(
                                        RichText::new("保存")
                                            .size(13.5)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(palette::accent())
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(egui::vec2(96.0, 34.0));
                                    if ui.add(save_btn).clicked() {
                                        save = true;
                                    }
                                    ui.add_space(6.0);

                                    let cancel_btn = egui::Button::new(
                                        RichText::new("取消").size(13.5).color(palette::ink()),
                                    )
                                    .fill(palette::surface_soft())
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(egui::vec2(80.0, 34.0));
                                    if ui.add(cancel_btn).clicked() {
                                        cancel = true;
                                    }

                                    ui.add_space(10.0);
                                    ui.label(
                                        RichText::new("Cmd+Enter 保存 · Esc 取消")
                                            .size(11.0)
                                            .color(palette::muted()),
                                    );
                                });
                            }
                        });
                });
        });

        if save {
            self.save_form();
        }
        if cancel {
            self.form = None;
        }
    }

}

fn meta_pair(ui: &mut egui::Ui, key: &str, value: &str) {
    ui.label(RichText::new(key).size(11.5).color(palette::muted()));
    ui.add_space(3.0);
    ui.label(RichText::new(value).size(12.5).color(palette::ink()));
    ui.add_space(16.0);
}

impl eframe::App for KnowledgeApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        crate::theme::set_mode(ui.ctx().theme() == egui::Theme::Dark);
        let ctx = ui.ctx().clone();
        self.drain_events();

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.form = None;
        }
        if self.form.is_some() && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Enter)) {
            self.save_form();
        }
        if self.form.is_none()
            && !ctx.egui_wants_keyboard_input()
            && ctx.input(|i| i.key_pressed(egui::Key::A))
        {
            self.open_form();
        }

        self.top_bar(ui);
        self.side_panel(ui);
        self.status_bar(ui);
        self.central(ui);
    }
}

impl Drop for KnowledgeApp {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

/// 把 NSVisualEffectView 作为窗口的 contentView，原有 GL 视图挂到它下面。
/// 这样材质在 GL 内容之后，才能真正透出磨砂，而不是盖住界面。
#[cfg(target_os = "macos")]
fn setup_glass(cc: &eframe::CreationContext<'_>) -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAutoresizingMaskOptions, NSColor, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSView,
        NSWindowOrderingMode, NSWindowStyleMask, NSWindowTitleVisibility,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("[glass] 不在主线程，跳过");
        return false;
    };
    let Ok(handle) = cc.window_handle() else {
        eprintln!("[glass] 拿不到窗口句柄");
        return false;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return false;
    };

    unsafe {
        let view: &NSView = &*(appkit.ns_view.as_ptr() as *const NSView);
        let Some(window) = view.window() else {
            eprintln!("[glass] 拿不到 NSWindow");
            return false;
        };

        window.setOpaque(false);
        let clear = NSColor::clearColor();
        window.setBackgroundColor(Some(&*clear));

        // 全尺寸内容 + 透明标题栏，红绿灯悬浮在内容上
        let mask = window.styleMask() | NSWindowStyleMask::FullSizeContentView;
        window.setStyleMask(mask);
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);

        // 不要替换 contentView：winit 仍然在自己的 view 上处理光标/事件，
        // 换成材质视图会让 winit 访问未初始化的 ivar。把材质插到 contentView
        // 的父视图（主题框架）里、排在 contentView 下面即可。
        let Some(old) = window.contentView() else {
            eprintln!("[glass] 拿不到 contentView");
            return false;
        };
        let Some(superview) = old.superview() else {
            eprintln!("[glass] 拿不到 contentView 的父视图");
            return false;
        };
        // 覆盖整个窗口框架（含标题栏区域），全尺寸内容时不会漏边
        let frame = superview.bounds();

        let effect =
            NSVisualEffectView::initWithFrame(mtm.alloc::<NSVisualEffectView>(), frame);
        effect.setMaterial(NSVisualEffectMaterial::Sidebar);
        effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        effect.setState(NSVisualEffectState::Active);
        effect.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        superview.addSubview_positioned_relativeTo(
            &effect,
            NSWindowOrderingMode::Below,
            Some(&old),
        );
    }

    true
}

#[cfg(not(target_os = "macos"))]
fn setup_glass(_: &eframe::CreationContext<'_>) -> bool {
    false
}

pub fn run() -> Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([780.0, 500.0])
            .with_title("考研数学 · 知识库")
            .with_transparent(true),
        ..Default::default()
    };
    eframe::run_native(
        "exam_kg",
        options,
        Box::new(|cc| Ok(Box::new(KnowledgeApp::new(cc)))),
    )
    .map_err(|err| anyhow::anyhow!("GUI 启动失败：{err}"))
}

/// 每天首次启动时把整个库复制到 `backups/day-N`，最多保留 7 份。
/// 知识库很小，复制成本可以忽略；写坏了至少还有一份能回退。
fn backup_db() {
    let src = std::path::Path::new(DB_PATH);
    if !src.is_dir() {
        return;
    }
    let base = std::path::Path::new("backups");
    if std::fs::create_dir_all(base).is_err() {
        return;
    }
    let day = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0);
    let dst = base.join(format!("day-{day}"));
    if dst.exists() {
        return;
    }
    if copy_dir(src, &dst).is_err() {
        let _ = std::fs::remove_dir_all(&dst);
        return;
    }
    prune_backups(base, 7);
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn prune_backups(base: &std::path::Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let mut days: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let n = name.strip_prefix("day-")?.parse::<u64>().ok()?;
            Some((n, entry.path()))
        })
        .collect();
    days.sort_by_key(|(n, _)| *n);
    if days.len() > keep {
        for (_, path) in days.iter().take(days.len() - keep) {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_chinese_font_on_macos() {
        if !cfg!(target_os = "macos") {
            return;
        }
        let found = super::pick_cjk_font();
        assert!(found.is_some(), "macOS 上应能找到含汉字的字体");
        let (_, bytes, _) = found.unwrap();
        assert!(bytes.len() > 1_000_000, "字体文件大小异常");
    }
}
