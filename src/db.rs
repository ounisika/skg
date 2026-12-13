// 数据层能力。GUI 目前只用到「列表 / 详情 / 保存」，
// 连边、相似检索、首次建库会在 M3 接上，先保留并关掉 dead_code 告警。
#![allow(dead_code)]

/// 节点类型：存储值、界面显示
pub const NODE_TYPES: [(&str, &str); 4] = [
    ("Concept", "概念"),
    ("Formula", "公式"),
    ("Problem", "题型"),
    ("Pitfall", "易错"),
];

/// 关系类型：存储值、界面显示
pub const REL_TYPES: [(&str, &str); 5] = [
    ("REQUIRES", "依赖"),
    ("CONFUSES_WITH", "易混"),
    ("DERIVES_FROM", "推导自"),
    ("EXAMINES", "考查"),
    ("INSTANCE_OF", "属于"),
];

use anyhow::Result;
use kuzu::{Connection, LogicalType, Value};
use serde::Serialize;

#[derive(Debug, Clone)]
pub struct GraphNode {
    pub name: String,
    pub node_type: String, // Concept / Formula / Problem / Pitfall
    pub chapter: String,
    pub content: String,
    pub confidence: f64,
    pub exam_weight: i64,
    pub embedding: [f32; 768],
}
#[derive(Debug, Clone, Serialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub rel_type: String,
}

#[derive(Debug, Clone)]
pub struct SimilarResult {
    pub n_name: String,
    pub n_type: String,
    pub n_content: String,
    pub dep_name: String,
    pub dep_type: String,
    pub dep_content: String,
    pub sim: f64,
}

/// 首次运行/删库后自动建表；已有表时什么都不做。
pub fn ensure_schema(conn: &mut Connection) -> Result<()> {
    if conn.query("MATCH (n:Node) RETURN count(*)").is_ok() {
        return Ok(());
    }
    init_schema(conn)
}

/// 删除节点（连同它的所有关系）。
pub fn delete_node(conn: &mut Connection, name: &str) -> Result<()> {
    let mut stmt = conn.prepare("MATCH (n:Node {name:$n}) DETACH DELETE n")?;
    conn.execute(&mut stmt, vec![("n", Value::String(name.to_string()))])?;
    Ok(())
}

/// 删除一条关系。rel_table 只接受已知类型，避免拼接注入。
pub fn delete_rel(conn: &mut Connection, rel_table: &str, a: &str, b: &str) -> Result<()> {
    anyhow::ensure!(
        REL_TYPES.iter().any(|(key, _)| *key == rel_table),
        "未知关系类型：{rel_table}"
    );
    let sql = format!(
        "MATCH (a:Node {{name:$a}})-[r:{}]->(b:Node {{name:$b}}) DELETE r",
        rel_table
    );
    let mut stmt = conn.prepare(&sql)?;
    let params = vec![
        ("a", Value::String(a.to_string())),
        ("b", Value::String(b.to_string())),
    ];
    conn.execute(&mut stmt, params)?;
    Ok(())
}

pub fn init_schema(conn: &mut Connection) -> Result<()> {
    // 单节点表，用 node_type 区分类型
    conn.query(
        "CREATE NODE TABLE Node (
            name STRING PRIMARY KEY,
            node_type STRING,
            chapter STRING,
            content STRING,
            confidence DOUBLE,
            exam_weight INT64,
            embedding FLOAT[768]
        )",
    )?;

    // 关系表只需要 Node -> Node，一行搞定！
    conn.query("CREATE REL TABLE REQUIRES (FROM Node TO Node);")?;
    conn.query("CREATE REL TABLE CONFUSES_WITH (FROM Node TO Node);")?;
    conn.query("CREATE REL TABLE DERIVES_FROM (FROM Node TO Node);")?;
    conn.query("CREATE REL TABLE EXAMINES (FROM Node TO Node);")?;
    conn.query("CREATE REL TABLE INSTANCE_OF (FROM Node TO Node);")?;

    Ok(())
}

#[allow(clippy::too_many_arguments)] // 参数就是节点字段，拆结构体会让调用方更啰嗦
pub fn upsert_node(
    conn: &mut Connection,
    node_type: &str,
    name: &str,
    chapter: &str,
    content: &str,
    confidence: f64,
    exam_weight: i64,
    embedding: &[f32; 768],
) -> Result<()> {
    let sql = r#"
        MERGE (n:Node {name: $name})
        SET n.node_type = $node_type,
            n.chapter = $chapter,
            n.content = $content,
            n.confidence = $confidence,
            n.exam_weight = $exam_weight,
            n.embedding = $embedding
    "#;
    let mut stmt = conn.prepare(sql)?;

    let vec_vals: Vec<Value> = embedding.iter().map(|f| Value::Float(*f)).collect();
    let list_val = Value::List(LogicalType::Float, vec_vals);

    let params = vec![
        ("name", Value::String(name.to_string())),
        ("node_type", Value::String(node_type.to_string())),
        ("chapter", Value::String(chapter.to_string())),
        ("content", Value::String(content.to_string())),
        ("confidence", Value::Double(confidence)),
        ("exam_weight", Value::Int64(exam_weight)),
        ("embedding", list_val),
    ];
    conn.execute(&mut stmt, params)?;
    Ok(())
}

pub fn add_rel(conn: &mut Connection, rel_table: &str, a: &str, b: &str) -> Result<()> {
    let sql = format!(
        "MATCH (a:Node {{name:$a}}), (b:Node {{name:$b}}) MERGE (a)-[:{}]->(b)",
        rel_table
    );
    let mut stmt = conn.prepare(&sql)?;
    let params = vec![
        ("a", Value::String(a.to_string())),
        ("b", Value::String(b.to_string())),
    ];
    conn.execute(&mut stmt, params)?;
    Ok(())
}

pub fn query_similar_deps(conn: &mut Connection, vec: &[f32;768], top_k: i64) -> Result<Vec<SimilarResult>> {
    // kuzu 的 LIMIT 不接受参数，只能把整数拼进语句（i64 无注入风险）
    let sql = format!(
        r#"
        MATCH (n:Node)
        WHERE n.embedding IS NOT NULL
        WITH n, array_cosine_similarity(n.embedding, $vec) AS sim
        ORDER BY sim DESC LIMIT {}
        MATCH path = (n)-[:REQUIRES*1..3]->(dep)
        RETURN n.name, n.node_type, n.content, dep.name, dep.node_type, dep.content, sim
    "#,
        top_k
    );
    let mut stmt = conn.prepare(&sql)?;

    let vec_vals: Vec<Value> = vec.iter().map(|f| Value::Float(*f)).collect();
    let list_val = Value::List(LogicalType::Float, vec_vals);

    let params = vec![("vec", list_val)];
    let res = conn.execute(&mut stmt, params)?;
    let mut out = Vec::new();
    for row in res {
        // row[0] n.name String
        let n_name = match &row[0] {
            Value::String(s) => s.clone(),
            _ => anyhow::bail!("expect string for n.name"),
        };
        let n_type = match &row[1] {
            Value::String(s) => s.clone(),
            _ => anyhow::bail!("expect string for n.node_type"),
        };
        let n_content = match &row[2] {
            Value::String(s) => s.clone(),
            _ => anyhow::bail!("expect string for n.content"),
        };
        let dep_name = match &row[3] {
            Value::String(s) => s.clone(),
            _ => anyhow::bail!("expect string for dep.name"),
        };
        let dep_type = match &row[4] {
            Value::String(s) => s.clone(),
            _ => anyhow::bail!("expect string for dep.node_type"),
        };
        let dep_content = match &row[5] {
            Value::String(s) => s.clone(),
            _ => anyhow::bail!("expect string for dep.content"),
        };
        let sim = match &row[6] {
            Value::Float(f) => *f as f64,   // FLOAT[768] 上算出的相似度是 FLOAT
            Value::Double(d) => *d,
            _ => anyhow::bail!("expect double for sim"),
        };

        out.push(SimilarResult {
            n_name, n_type, n_content, dep_name, dep_type, dep_content, sim
        })
    }
    Ok(out)
}

/// 按向量找最相近的节点（排除自身），用于 TUI 的“相似知识点”检索。
pub fn query_nearest(
    conn: &mut Connection,
    vec: &[f32; 768],
    exclude: &str,
    top_k: i64,
) -> Result<Vec<(String, String, f64)>> {
    // 同上：LIMIT 不支持参数，整数拼接安全
    let sql = format!(
        r#"
        MATCH (n:Node)
        WHERE n.embedding IS NOT NULL AND n.name <> $exclude
        WITH n, array_cosine_similarity(n.embedding, $vec) AS sim
        ORDER BY sim DESC LIMIT {}
        RETURN n.name, n.node_type, sim
    "#,
        top_k
    );
    let mut stmt = conn.prepare(&sql)?;

    let vec_vals: Vec<Value> = vec.iter().map(|f| Value::Float(*f)).collect();
    let params = vec![
        ("vec", Value::List(LogicalType::Float, vec_vals)),
        ("exclude", Value::String(exclude.to_string())),
    ];
    let res = conn.execute(&mut stmt, params)?;
    let mut out = Vec::new();
    for row in res {
        let name = match &row[0] {
            Value::String(s) => s.clone(),
            _ => continue,
        };
        let ty = match &row[1] {
            Value::String(s) => s.clone(),
            _ => continue,
        };
        let sim = match &row[2] {
            Value::Float(f) => *f as f64,
            Value::Double(d) => *d,
            _ => 0.0,
        };
        out.push((name, ty, sim));
    }
    Ok(out)
}

pub fn list_all_nodes(conn: &mut Connection) -> Result<Vec<GraphNode>> {
    let sql = "MATCH (n:Node) RETURN n.name, n.node_type, n.chapter, n.content, n.confidence, n.exam_weight, n.embedding";
    let mut stmt = conn.prepare(sql)?;
    let res = conn.execute(&mut stmt, vec![])?;
    let mut list = Vec::new();
    for row in res {
        let name = match &row[0] { Value::String(s) => s.clone(), _ => anyhow::bail!("name not string") };
        let ty = match &row[1] { Value::String(s) => s.clone(), _ => anyhow::bail!("node_type not string") };
        let ch = match &row[2] { Value::String(s) => s.clone(), _ => anyhow::bail!("chapter not string") };
        let cont = match &row[3] { Value::String(s) => s.clone(), _ => anyhow::bail!("content not string") };
        let conf = match &row[4] { Value::Double(d) => *d, _ => anyhow::bail!("confidence not double") };
        let ew = match &row[5] { Value::Int64(i) => *i, _ => anyhow::bail!("exam_weight not int64") };
        let lst = match &row[6] {
            Value::List(_, items) | Value::Array(_, items) => items,
            _ => anyhow::bail!("embedding is not list"),
        };
        let mut emb = [0.0f32;768];
        for (i, v) in lst.iter().enumerate() {
            if i < 768 {
                emb[i] = match v {
                    Value::Float(f) => *f,
                    Value::Double(d) => *d as f32,
                    _ => 0.0,
                };
            }
        }
        list.push(GraphNode {
            name, node_type: ty, chapter: ch, content: cont, confidence: conf, exam_weight: ew, embedding: emb
        });
    }
    Ok(list)
}

/// 一条关系（方向由 from/to 表达）
#[derive(Debug, Clone)]
pub struct Edge {
    pub from: String,
    pub rel: String,
    pub to: String,
}

/// 一次性取出所有边，GUI 在内存里按节点过滤，避免每次选中都查库。
pub fn list_all_edges(conn: &mut Connection) -> Result<Vec<Edge>> {
    let sql = "MATCH (a:Node)-[r]->(b:Node) RETURN a.name, label(r), b.name";
    let mut stmt = conn.prepare(sql)?;
    let res = conn.execute(&mut stmt, vec![])?;
    let mut out = Vec::new();
    for row in res {
        let from = match &row[0] {
            Value::String(s) => s.clone(),
            _ => continue,
        };
        let rel = match &row[1] {
            Value::String(s) => s.clone(),
            _ => continue,
        };
        let to = match &row[2] {
            Value::String(s) => s.clone(),
            _ => continue,
        };
        out.push(Edge { from, rel, to });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuzu::{Database, SystemConfig};
    use std::path::PathBuf;

    fn tmpdir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("kgdb-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn add_rel_is_idempotent_and_readable() -> Result<()> {
        let dir = tmpdir("edges");
        let db = Database::new(&dir, SystemConfig::default().enable_compression(false))?;
        let mut conn = Connection::new(&db)?;
        init_schema(&mut conn)?;

        let emb = [0.0f32; 768];
        upsert_node(&mut conn, "Concept", "导数", "高数", "变化率", 0.8, 3, &emb)?;
        upsert_node(&mut conn, "Formula", "导数定义", "高数", "极限", 0.9, 4, &emb)?;

        add_rel(&mut conn, "REQUIRES", "导数", "导数定义")?;
        add_rel(&mut conn, "REQUIRES", "导数", "导数定义")?; // 重复连边应幂等

        let edges = list_all_edges(&mut conn)?;
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].from, "导数");
        assert_eq!(edges[0].rel, "REQUIRES");
        assert_eq!(edges[0].to, "导数定义");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use kuzu::{Database, SystemConfig};

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("kgschema-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn ensure_schema_is_idempotent_on_empty_db() -> Result<()> {
        let dir = tmpdir("ensure");
        let db = Database::new(&dir, SystemConfig::default().enable_compression(false))?;
        let mut conn = Connection::new(&db)?;

        // 空库：第一次建表，第二次应直接通过
        ensure_schema(&mut conn)?;
        ensure_schema(&mut conn)?;
        assert_eq!(list_all_nodes(&mut conn)?.len(), 0);

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn delete_node_and_relation() -> Result<()> {
        let dir = tmpdir("delete");
        let db = Database::new(&dir, SystemConfig::default().enable_compression(false))?;
        let mut conn = Connection::new(&db)?;
        ensure_schema(&mut conn)?;

        let emb = [0.0f32; 768];
        upsert_node(&mut conn, "Concept", "导数", "高数", "", 0.8, 3, &emb)?;
        upsert_node(&mut conn, "Formula", "导数定义", "高数", "", 0.9, 4, &emb)?;
        add_rel(&mut conn, "REQUIRES", "导数", "导数定义")?;

        delete_rel(&mut conn, "REQUIRES", "导数", "导数定义")?;
        assert_eq!(list_all_edges(&mut conn)?.len(), 0);

        delete_node(&mut conn, "导数")?;
        let nodes = list_all_nodes(&mut conn)?;
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].name, "导数定义");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
