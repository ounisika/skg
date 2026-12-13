//! JSON 导出/导入：把节点（含向量）和关系写成一个可备份、可迁移的文件。

use std::path::Path;

use anyhow::{Context, Result};
use kuzu::Connection;
use serde::{Deserialize, Serialize};

use crate::db;

#[derive(Serialize, Deserialize)]
pub struct ExportFile {
    pub version: u32,
    pub nodes: Vec<ExportNode>,
    pub edges: Vec<ExportEdge>,
}

#[derive(Serialize, Deserialize)]
pub struct ExportNode {
    pub name: String,
    pub node_type: String,
    pub chapter: String,
    pub content: String,
    pub confidence: f64,
    pub exam_weight: i64,
    pub embedding: Vec<f32>,
}

#[derive(Serialize, Deserialize)]
pub struct ExportEdge {
    pub from: String,
    pub rel: String,
    pub to: String,
}

pub fn export(conn: &mut Connection, path: &Path) -> Result<usize> {
    let nodes = db::list_all_nodes(conn)?;
    let edges = db::list_all_edges(conn)?;

    let file = ExportFile {
        version: 1,
        nodes: nodes
            .into_iter()
            .map(|n| ExportNode {
                name: n.name,
                node_type: n.node_type,
                chapter: n.chapter,
                content: n.content,
                confidence: n.confidence,
                exam_weight: n.exam_weight,
                embedding: n.embedding.to_vec(),
            })
            .collect(),
        edges: edges
            .into_iter()
            .map(|e| ExportEdge {
                from: e.from,
                rel: e.rel,
                to: e.to,
            })
            .collect(),
    };

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&file)?;
    std::fs::write(path, json).with_context(|| format!("写入 {}", path.display()))?;
    Ok(file.nodes.len())
}

pub fn import(conn: &mut Connection, path: &Path) -> Result<(usize, usize)> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("读取 {}", path.display()))?;
    let file: ExportFile = serde_json::from_str(&text)
        .with_context(|| format!("解析 {}", path.display()))?;
    anyhow::ensure!(file.version == 1, "不支持的导出文件版本：{}", file.version);

    db::ensure_schema(conn)?;

    let mut nodes = 0;
    for node in &file.nodes {
        anyhow::ensure!(
            node.embedding.len() == 768,
            "节点「{}」的向量是 {} 维，当前库需要 768 维（请先重算向量再导出）",
            node.name,
            node.embedding.len()
        );
        let mut emb = [0.0f32; 768];
        emb.copy_from_slice(&node.embedding);
        db::upsert_node(
            conn,
            &node.node_type,
            &node.name,
            &node.chapter,
            &node.content,
            node.confidence,
            node.exam_weight,
            &emb,
        )?;
        nodes += 1;
    }

    let mut edges = 0;
    for edge in &file.edges {
        db::add_rel(conn, &edge.rel, &edge.from, &edge.to)?;
        edges += 1;
    }

    Ok((nodes, edges))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuzu::{Database, SystemConfig};

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("kgexport-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn export_import_roundtrip() -> Result<()> {
        let dir = tmpdir("src");
        let db = Database::new(&dir, SystemConfig::default().enable_compression(false))?;
        let mut conn = Connection::new(&db)?;
        db::init_schema(&mut conn)?;

        let mut emb = [0.0f32; 768];
        emb[0] = 0.5;
        emb[1] = -0.25;
        db::upsert_node(&mut conn, "Concept", "导数", "高数", "变化率", 0.8, 3, &emb)?;
        db::upsert_node(&mut conn, "Formula", "导数定义", "高数", "极限", 0.9, 4, &emb)?;
        db::add_rel(&mut conn, "REQUIRES", "导数", "导数定义")?;

        let file = dir.join("dump.json");
        let count = export(&mut conn, &file)?;
        assert_eq!(count, 2);

        let dst = tmpdir("dst");
        let db2 = Database::new(&dst, SystemConfig::default().enable_compression(false))?;
        let mut conn2 = Connection::new(&db2)?;
        let (nodes, edges) = import(&mut conn2, &file)?;
        assert_eq!((nodes, edges), (2, 1));

        let restored = db::list_all_nodes(&mut conn2)?;
        assert_eq!(restored.len(), 2);
        let d = restored.iter().find(|n| n.name == "导数").unwrap();
        assert!((d.embedding[0] - 0.5).abs() < 1e-6);
        assert!((d.embedding[1] + 0.25).abs() < 1e-6);
        assert_eq!(db::list_all_edges(&mut conn2)?.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&dst);
        Ok(())
    }
}
