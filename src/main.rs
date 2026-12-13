use anyhow::Result;
use kuzu::{Connection, Database, SystemConfig, Value};

mod db;
mod embed;
mod export;
mod graph;
mod gui;
mod math;
mod markdown;
mod theme;

fn main() -> Result<()> {
    // 自检：不进入界面，直接验证 key / 网络 / 维度
    if std::env::args().any(|a| a == "--check-embed") {
        return check_embed();
    }
    // 自检：确认能加载到中文 TTF（不打开窗口）
    if std::env::args().any(|a| a == "--check-fonts") {
        return check_fonts();
    }
    // 诊断：逐列读一遍知识库，定位是哪个查询出错
    if let Some(i) = std::env::args().position(|a| a == "--dump") {
        let args: Vec<String> = std::env::args().collect();
        let dir = args.get(i + 1).cloned().unwrap_or_else(|| "./kg_db".into());
        return dump_db(&dir);
    }
    // 导出：JSON（含向量），用于备份/迁移
    if let Some(i) = std::env::args().position(|a| a == "--export") {
        let args: Vec<String> = std::env::args().collect();
        let path = args
            .get(i + 1)
            .cloned()
            .unwrap_or_else(|| "exports/kg.json".to_string());
        let db = Database::new("./kg_db", SystemConfig::default().enable_compression(false))?;
        let mut conn = Connection::new(&db)?;
        db::ensure_schema(&mut conn)?;
        let n = export::export(&mut conn, std::path::Path::new(&path))?;
        println!("已导出 {n} 个节点到 {path}");
        return Ok(());
    }
    // 导入：从 JSON 恢复（同名节点覆盖，关系幂等）
    if let Some(i) = std::env::args().position(|a| a == "--import") {
        let args: Vec<String> = std::env::args().collect();
        let Some(path) = args.get(i + 1).cloned() else {
            anyhow::bail!("用法：cargo run -- --import <json>");
        };
        let db = Database::new("./kg_db", SystemConfig::default().enable_compression(false))?;
        let mut conn = Connection::new(&db)?;
        let (n, e) = export::import(&mut conn, std::path::Path::new(&path))?;
        println!("已导入 {n} 个节点、{e} 条关系");
        return Ok(());
    }

    // 迁移：把旧库除向量外的数据搬到关闭压缩的新库（向量用哈希重建，之后可在界面上「重算向量」）
    if let Some(i) = std::env::args().position(|a| a == "--migrate") {
        let args: Vec<String> = std::env::args().collect();
        let old = args.get(i + 1).cloned().unwrap_or_else(|| "kg_db".into());
        let new = args.get(i + 2).cloned().unwrap_or_else(|| "kg_db.new".into());
        return migrate(&old, &new);
    }
    gui::run()
}

fn check_fonts() -> Result<()> {
    match gui::pick_cjk_font() {
        Some((label, bytes, index)) => {
            println!(
                "字体：{label}（face #{index}，{:.1} MB，已确认含“考/数”字形）",
                bytes.len() as f64 / 1024.0 / 1024.0
            );
        }
        None => println!("未找到可用的中文 TTF：界面里的中文会显示成方块"),
    }
    Ok(())
}

/// `cargo run -- --check-embed`：打印当前向量来源和一组样例的相似度，
/// 用来确认 DASHSCOPE_API_KEY / 网络 / 维度 / 语义排序是否正常，不碰数据库。
fn check_embed() -> Result<()> {
    let e = embed::Embedder::from_env();
    println!("向量来源：{}", e.describe());
    if !e.is_real() {
        println!("（未配置 DASHSCOPE_API_KEY，下面是字符哈希结果，只反映字面重叠）");
    }

    let pairs = [
        ("导数", "微分", "同族概念，应偏高"),
        ("导数", "求导", "同义表达，应偏高"),
        ("导数", "极限", "相关但较远"),
        ("导数", "倒数", "字面像、语义无关，应偏低"),
        ("极限", "连续", "概念相邻，应偏高"),
    ];

    // 只算 6 次向量，避免同一术语重复请求
    let mut cache = std::collections::HashMap::new();
    for (a, b, _) in pairs {
        for t in [a, b] {
            if !cache.contains_key(t) {
                cache.insert(t, e.embed(t)?);
            }
        }
    }
    let cos = |a: &str, b: &str| -> f32 {
        cache[a].iter().zip(&cache[b]).map(|(x, y)| x * y).sum()
    };

    for (a, b, note) in pairs {
        println!("{a:4} vs {b:4}  {:.4}   {note}", cos(a, b));
    }
    if cos("导数", "倒数") >= cos("导数", "微分") {
        println!("⚠ 导数-倒数 不低于 导数-微分：相似检索可能把“倒数”排在“微分”前面。");
    }
    Ok(())
}

fn dump_db(dir: &str) -> Result<()> {
    let db = Database::new(dir, SystemConfig::default())?;
    let conn = Connection::new(&db)?;

    let queries = [
        ("count", "MATCH (n:Node) RETURN count(*)"),
        ("name/type/chapter/content", "MATCH (n:Node) RETURN n.name, n.node_type, n.chapter, n.content"),
        ("confidence", "MATCH (n:Node) RETURN n.name, n.confidence"),
        ("exam_weight", "MATCH (n:Node) RETURN n.name, n.exam_weight"),
        ("embedding", "MATCH (n:Node) RETURN n.name, n.embedding"),
        ("edges", "MATCH (a:Node)-[r]->(b:Node) RETURN a.name, label(r), b.name"),
    ];

    for (label, sql) in queries {
        match conn.prepare(sql) {
            Ok(mut stmt) => match conn.execute(&mut stmt, vec![]) {
                Ok(mut res) => println!("== {label} ==\n{}", res.display()),
                Err(err) => println!("== {label} ==\nERR: {err}"),
            },
            Err(err) => println!("== {label} ==\nPREPARE ERR: {err}"),
        }
    }
    Ok(())
}

fn migrate(old: &str, new: &str) -> Result<()> {
    let old_db = Database::new(old, SystemConfig::default())?;
    let old_conn = Connection::new(&old_db)?;

    let mut nodes = Vec::new();
    {
        let mut stmt = old_conn.prepare(
            "MATCH (n:Node) RETURN n.name, n.node_type, n.chapter, n.content, n.confidence, n.exam_weight",
        )?;
        for row in old_conn.execute(&mut stmt, vec![])? {
            let name = match &row[0] { Value::String(s) => s.clone(), _ => continue };
            let ty = match &row[1] { Value::String(s) => s.clone(), _ => continue };
            let chapter = match &row[2] { Value::String(s) => s.clone(), _ => String::new() };
            let content = match &row[3] { Value::String(s) => s.clone(), _ => String::new() };
            let confidence = match &row[4] { Value::Double(d) => *d, _ => 0.5 };
            let weight = match &row[5] { Value::Int64(i) => *i, _ => 0 };
            nodes.push((name, ty, chapter, content, confidence, weight));
        }
    }

    let mut edges = Vec::new();
    {
        let mut stmt =
            old_conn.prepare("MATCH (a:Node)-[r]->(b:Node) RETURN a.name, label(r), b.name")?;
        for row in old_conn.execute(&mut stmt, vec![])? {
            let a = match &row[0] { Value::String(s) => s.clone(), _ => continue };
            let rel = match &row[1] { Value::String(s) => s.clone(), _ => continue };
            let b = match &row[2] { Value::String(s) => s.clone(), _ => continue };
            edges.push((a, rel, b));
        }
    }
    drop(old_conn);

    if std::path::Path::new(new).exists() {
        anyhow::bail!("目标已存在，拒绝覆盖：{new}");
    }
    let new_db = Database::new(new, SystemConfig::default().enable_compression(false))?;
    let mut conn = Connection::new(&new_db)?;
    db::init_schema(&mut conn)?;

    let hasher = embed::Embedder::hash();
    for (name, ty, chapter, content, confidence, weight) in &nodes {
        let emb = hasher.embed(&format!("{name} {chapter} {content}"))?;
        db::upsert_node(&mut conn, ty, name, chapter, content, *confidence, *weight, &emb)?;
    }
    for (a, rel, b) in &edges {
        db::add_rel(&mut conn, rel, a, b)?;
    }

    let n = db::list_all_nodes(&mut conn)?.len();
    let e = db::list_all_edges(&mut conn)?.len();
    println!("迁移完成：{n} 个节点，{e} 条关系 → {new}");
    Ok(())
}
