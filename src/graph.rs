//! 知识图谱主页：力导向布局 + egui 画布。
//!
//! 布局在虚拟画布（1200×800）里算一次后缓存，窗口缩放只改变视图变换，
//! 不重新布局。拖动平移、双指缩放、点击节点返回节点名。

use std::collections::{HashMap, HashSet};

use eframe::egui;
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use crate::db::{Edge, GraphNode};
use crate::theme::{palette, rel_zh, type_palette, type_zh, NODE_TYPES};

const VIRT_W: f32 = 1200.0;
const VIRT_H: f32 = 800.0;
const ITERATIONS: usize = 260;

pub struct GraphState {
    pos: HashMap<String, Pos2>,
    pan: Vec2,
    zoom: f32,
    sig: u64,
    hidden_types: HashSet<String>,
    chapter: Option<String>,
}

impl Default for GraphState {
    fn default() -> Self {
        Self {
            pos: HashMap::new(),
            pan: Vec2::ZERO,
            zoom: 1.0,
            sig: 0,
            hidden_types: HashSet::new(),
            chapter: None,
        }
    }
}

impl GraphState {
    pub fn is_visible(&self, node: &GraphNode) -> bool {
        !self.hidden_types.contains(&node.node_type)
            && self.chapter.as_deref().is_none_or(|c| node.chapter == c)
    }

    pub fn hidden(&self, node_type: &str) -> bool {
        self.hidden_types.contains(node_type)
    }

    pub fn toggle_type(&mut self, node_type: &str) {
        if !self.hidden_types.remove(node_type) {
            self.hidden_types.insert(node_type.to_string());
        }
    }

    pub fn chapter_filter(&self) -> Option<&str> {
        self.chapter.as_deref()
    }

    pub fn set_chapter_filter(&mut self, chapter: Option<String>) {
        self.chapter = chapter;
    }

    pub fn reset_filters(&mut self) {
        self.hidden_types.clear();
        self.chapter = None;
    }

    /// 力导向布局。只在节点/边集合变化时重算，避免每次保存都让图“跳一下”。
    pub fn relayout(&mut self, nodes: &[GraphNode], edges: &[Edge]) {
        let sig = signature(nodes, edges);
        if sig == self.sig && !self.pos.is_empty() {
            return;
        }
        self.sig = sig;

        self.pos
            .retain(|name, _| nodes.iter().any(|n| &n.name == name));

        let n = nodes.len();
        if n == 0 {
            self.pos.clear();
            return;
        }

        // 新节点用黄金角螺旋初始化，已有节点保持当前位置
        for (i, node) in nodes.iter().enumerate() {
            self.pos.entry(node.name.clone()).or_insert_with(|| {
                let angle = i as f32 * 2.399_963;
                let radius =
                    (VIRT_W.min(VIRT_H) * 0.36) * ((i as f32 + 1.0) / n as f32).sqrt();
                pos2(
                    VIRT_W / 2.0 + radius * angle.cos(),
                    VIRT_H / 2.0 + radius * angle.sin(),
                )
            });
        }

        let idx: HashMap<&str, usize> = nodes
            .iter()
            .enumerate()
            .map(|(i, node)| (node.name.as_str(), i))
            .collect();
        let mut p: Vec<Pos2> = nodes.iter().map(|node| self.pos[&node.name]).collect();

        let k = (VIRT_W * VIRT_H / n as f32).sqrt() * 0.75;
        let center = pos2(VIRT_W / 2.0, VIRT_H / 2.0);
        let mut disp = vec![Vec2::ZERO; n];

        for _ in 0..ITERATIONS {
            for d in disp.iter_mut() {
                *d = Vec2::ZERO;
            }

            // 斥力
            for i in 0..n {
                for j in (i + 1)..n {
                    let delta = p[j] - p[i];
                    let dist = delta.length().max(0.1);
                    let dir = delta / dist;
                    let force = k * k / dist;
                    disp[i] -= dir * force;
                    disp[j] += dir * force;
                }
            }

            // 边上的弹簧力
            for edge in edges {
                let (Some(&i), Some(&j)) =
                    (idx.get(edge.from.as_str()), idx.get(edge.to.as_str()))
                else {
                    continue;
                };
                if i == j {
                    continue;
                }
                let delta = p[j] - p[i];
                let dist = delta.length().max(0.1);
                let dir = delta / dist;
                let force = dist * dist / k;
                disp[i] += dir * force;
                disp[j] -= dir * force;
            }

            // 轻微向心 + 限幅移动
            for i in 0..n {
                disp[i] += (center - p[i]) * 0.02;
                let step = disp[i].length().min(28.0);
                if step > 0.0 {
                    p[i] += disp[i].normalized() * step;
                }
                p[i].x = p[i].x.clamp(70.0, VIRT_W - 70.0);
                p[i].y = p[i].y.clamp(70.0, VIRT_H - 70.0);
            }
        }

        for (i, node) in nodes.iter().enumerate() {
            self.pos.insert(node.name.clone(), p[i]);
        }
    }

    fn zoom_by(&mut self, factor: f32, anchor: Pos2, center: Pos2) {
        let old = self.zoom;
        let new = (old * factor).clamp(0.3, 3.0);
        if (new - old).abs() < 1e-6 {
            return;
        }
        let ratio = new / old;
        self.pan = anchor - center - (anchor - center - self.pan) * ratio;
        self.zoom = new;
    }

    /// 画图谱，返回被点击的节点名。
    pub fn draw(
        &mut self,
        ui: &mut egui::Ui,
        nodes: &[GraphNode],
        edges: &[Edge],
    ) -> Option<String> {
        if nodes.is_empty() {
            return None;
        }

        let size = ui.available_size();
        if size.x < 10.0 || size.y < 10.0 {
            return None;
        }
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        let vis: Vec<bool> = nodes.iter().map(|n| self.is_visible(n)).collect();

        let scale = (rect.width() / VIRT_W).min(rect.height() / VIRT_H) * self.zoom;
        let center = rect.center();

        if resp.dragged() {
            self.pan += resp.drag_delta();
        }

        // 缩放：滚轮 / 触控板捏合；以指针位置为锚点，避免“缩放后跑掉”
        let hover_pos = resp.hover_pos();
        let mut zoom_factor = 1.0f32;
        if resp.hovered() {
            let pinch = ui.input(|i| i.zoom_delta());
            if (pinch - 1.0).abs() > 1e-4 {
                zoom_factor *= pinch;
            }
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.01 {
                zoom_factor *= (scroll * 0.0015).exp();
            }
        }
        if (zoom_factor - 1.0).abs() > 1e-4 {
            let anchor = hover_pos.unwrap_or(center);
            self.zoom_by(zoom_factor, anchor, center);
        }

        let to_screen = |p: Pos2| {
            center + (p - pos2(VIRT_W / 2.0, VIRT_H / 2.0)) * scale + self.pan
        };

        // 屏幕坐标与半径
        let placed: Vec<(Pos2, f32)> = nodes
            .iter()
            .map(|node| {
                let r = 14.0 + (node.exam_weight.clamp(0, 10) as f32) * 0.8;
                (to_screen(self.pos[&node.name]), r)
            })
            .collect();

        let hovered_node = resp.hover_pos().and_then(|cursor| {
            placed
                .iter()
                .enumerate()
                .find(|(i, (p, r))| vis[*i] && p.distance(cursor) <= r + 4.0)
                .map(|(i, _)| i)
        });

        // 边
        let edge_color = if crate::theme::is_dark() {
            Color32::from_rgba_unmultiplied(190, 195, 205, 170)
        } else {
            Color32::from_rgba_unmultiplied(120, 120, 125, 160)
        };
        let edge_stroke = Stroke::new(1.2, edge_color);
        for edge in edges {
            let Some(i) = nodes.iter().position(|n| n.name == edge.from) else {
                continue;
            };
            let Some(j) = nodes.iter().position(|n| n.name == edge.to) else {
                continue;
            };
            if !vis[i] || !vis[j] {
                continue;
            }
            let (pa, ra) = placed[i];
            let (pb, rb) = placed[j];
            let delta = pb - pa;
            let dist = delta.length();
            if dist < 1.0 {
                continue;
            }
            let dir = delta / dist;
            let start = pa + dir * (ra + 2.0);
            let tip = pb - dir * (rb + 3.0);
            painter.line_segment([start, tip], edge_stroke);

            // 箭头
            let base = tip - dir * 7.0;
            let perp = vec2(-dir.y, dir.x) * 3.6;
            painter.line_segment([tip, base + perp], edge_stroke);
            painter.line_segment([tip, base - perp], edge_stroke);

            // 边标签（缩得太小或边太多就不画，避免糊成一团）
            if scale > 0.35 && edges.len() <= 60 {
                let mid = start + (tip - start) * 0.5;
                painter.text(
                    mid + vec2(0.0, -8.0),
                    Align2::CENTER_BOTTOM,
                    rel_zh(&edge.rel),
                    FontId::proportional(9.0),
                    palette::muted(),
                );
            }
        }

        // 节点
        for (i, node) in nodes.iter().enumerate() {
            if !vis[i] {
                continue;
            }
            let (p, r) = placed[i];
            let (fill, _) = type_palette(&node.node_type);
            let is_hovered = hovered_node == Some(i);

            if is_hovered {
                painter.circle_stroke(p, r + 5.0, Stroke::new(2.0, fill));
            }
            painter.circle_filled(p, r, fill);
            painter.circle_stroke(p, r, Stroke::new(2.0, Color32::WHITE));

            let label = short(&node.name, 10);
            painter.text(
                p + vec2(0.0, r + 5.0),
                Align2::CENTER_TOP,
                label,
                FontId::proportional(11.0),
                palette::ink(),
            );

        }

        if hovered_node.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        // 悬停提示
        if let Some(i) = hovered_node {
            if let Some(p) = resp.hover_pos() {
                let n = &nodes[i];
                let tip = Rect::from_min_size(p + vec2(16.0, 18.0), vec2(236.0, 64.0));
                painter.rect_filled(tip, CornerRadius::same(8), palette::surface());
                painter.rect_stroke(
                    tip,
                    CornerRadius::same(8),
                    Stroke::new(1.0, palette::hairline()),
                    StrokeKind::Inside,
                );
                painter.text(
                    tip.min + vec2(10.0, 8.0),
                    Align2::LEFT_TOP,
                    &n.name,
                    FontId::proportional(12.0),
                    palette::ink(),
                );
                let meta = format!(
                    "{} · {} · 考频 {}",
                    type_zh(&n.node_type),
                    if n.chapter.is_empty() {
                        "未分章"
                    } else {
                        n.chapter.as_str()
                    },
                    n.exam_weight
                );
                painter.text(
                    tip.min + vec2(10.0, 28.0),
                    Align2::LEFT_TOP,
                    meta,
                    FontId::proportional(10.5),
                    palette::muted(),
                );
                painter.text(
                    tip.min + vec2(10.0, 45.0),
                    Align2::LEFT_TOP,
                    "点击查看详情",
                    FontId::proportional(10.0),
                    palette::accent(),
                );
            }
        }

        // 缩放按钮（右上角）
        let btn_w = 30.0;
        let btn_h = 26.0;
        let gap = 4.0;
        let plus_rect = Rect::from_min_size(
            pos2(
                rect.right() - 12.0 - (btn_w * 2.0 + gap + 46.0),
                rect.top() + 12.0,
            ),
            vec2(btn_w, btn_h),
        );
        let minus_rect = plus_rect.translate(vec2(btn_w + gap, 0.0));
        let reset_rect = Rect::from_min_size(
            pos2(minus_rect.right() + gap, plus_rect.top()),
            vec2(46.0, btn_h),
        );
        for (r, label) in [
            (plus_rect, "＋"),
            (minus_rect, "－"),
            (reset_rect, "复位"),
        ] {
            painter.rect_filled(r, CornerRadius::same(6), palette::surface());
            painter.rect_stroke(
                r,
                CornerRadius::same(6),
                Stroke::new(1.0, palette::hairline()),
                StrokeKind::Inside,
            );
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(12.0),
                palette::ink(),
            );
        }

        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                if plus_rect.contains(p) {
                    self.zoom_by(1.25, rect.center(), rect.center());
                    return None;
                }
                if minus_rect.contains(p) {
                    self.zoom_by(0.8, rect.center(), rect.center());
                    return None;
                }
                if reset_rect.contains(p) {
                    self.zoom = 1.0;
                    self.pan = Vec2::ZERO;
                    return None;
                }
            }
        }

        // 图例
        let mut x = rect.left() + 20.0;
        let y = rect.bottom() - 22.0;
        for (key, zh) in NODE_TYPES {
            let (fill, _) = type_palette(key);
            painter.circle_filled(pos2(x, y), 4.0, fill);
            painter.text(
                pos2(x + 10.0, y),
                Align2::LEFT_CENTER,
                zh,
                FontId::proportional(10.0),
                palette::muted(),
            );
            x += 58.0;
        }

        if resp.double_clicked() && hovered_node.is_none() {
            self.pan = Vec2::ZERO;
            self.zoom = 1.0;
        }

        if resp.clicked() {
            if let Some(i) = hovered_node {
                return Some(nodes[i].name.clone());
            }
        }
        None
    }
}

fn short(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max).collect::<String>())
    } else {
        s.to_string()
    }
}

fn signature(nodes: &[GraphNode], edges: &[Edge]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
    names.sort_unstable();
    for name in names {
        hash_str(&mut h, name);
    }
    let mut triples: Vec<(&str, &str, &str)> = edges
        .iter()
        .map(|e| (e.from.as_str(), e.rel.as_str(), e.to.as_str()))
        .collect();
    triples.sort_unstable();
    for (a, r, b) in triples {
        hash_str(&mut h, a);
        hash_str(&mut h, r);
        hash_str(&mut h, b);
    }
    h
}

fn hash_str(h: &mut u64, s: &str) {
    for b in s.bytes() {
        *h ^= b as u64;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    *h ^= 0xff;
    *h = h.wrapping_mul(0x0000_0100_0000_01b3);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, weight: i64) -> GraphNode {
        GraphNode {
            name: name.to_string(),
            node_type: "Concept".to_string(),
            chapter: String::new(),
            content: String::new(),
            confidence: 0.8,
            exam_weight: weight,
            embedding: [0.0; 768],
        }
    }

    fn edge(a: &str, b: &str) -> Edge {
        Edge {
            from: a.to_string(),
            rel: "REQUIRES".to_string(),
            to: b.to_string(),
        }
    }

    #[test]
    fn layout_is_bounded_and_stable() {
        let nodes = vec![node("a", 3), node("b", 5), node("c", 1), node("d", 0)];
        let edges = vec![edge("a", "b"), edge("b", "c"), edge("c", "d")];

        let mut state = GraphState::default();
        state.relayout(&nodes, &edges);
        assert_eq!(state.pos.len(), 4);
        for p in state.pos.values() {
            assert!(p.x.is_finite() && p.y.is_finite());
            assert!((60.0..=VIRT_W - 60.0).contains(&p.x), "x={}", p.x);
            assert!((60.0..=VIRT_H - 60.0).contains(&p.y), "y={}", p.y);
        }

        let snapshot = state.pos.clone();
        state.relayout(&nodes, &edges);
        for (name, p) in snapshot {
            assert_eq!(state.pos[&name], p, "同签名不应移动 {name}");
        }
    }

    #[test]
    fn layout_handles_single_node() {
        let mut state = GraphState::default();
        state.relayout(&[node("only", 3)], &[]);
        let p = state.pos["only"];
        assert!(p.x.is_finite() && p.y.is_finite());
    }
}
