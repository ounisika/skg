//! 语义向量：调用 DashScope（OpenAI 兼容）embedding 接口。
//!
//! 复用 `reqwest`，默认 `qwen3.7-text-embedding-flash` + `dimensions=768`，与 kuzu 的
//! `FLOAT[768]` 对齐。未配置 key 时退化为字符哈希向量，保证程序离线也能用
//! （但此时只有字面相似，没有语义）。
//!
//! 环境变量：
//! - `DASHSCOPE_API_KEY`（或 `KG_EMBED_API_KEY`）：必填，否则走哈希兜底
//! - `KG_EMBED_BASE_URL`：默认 `https://dashscope.aliyuncs.com/compatible-mode/v1`
//! - `KG_EMBED_MODEL`：默认 `qwen3.7-text-embedding-flash`（也可换 `text-embedding-v4` 等）

use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// 与 kuzu 表结构一致的向量维度。
pub const EMBED_DIM: usize = 768;
pub const DEFAULT_BASE_URL: &str = "https://dashscope.aliyuncs.com/compatible-mode/v1";
pub const DEFAULT_MODEL: &str = "qwen3.7-text-embedding-flash";

pub struct Embedder {
    backend: Backend,
}

enum Backend {
    Api {
        client: reqwest::blocking::Client,
        base_url: String,
        api_key: String,
        model: String,
    },
    Hash,
}

impl Embedder {
    /// 从环境变量读配置；没有 key 时退化为字符哈希（界面会显示当前模式）。
    pub fn from_env() -> Self {
        let api_key = ["DASHSCOPE_API_KEY", "KG_EMBED_API_KEY"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.trim().is_empty());

        let Some(api_key) = api_key else {
            eprintln!(
                "[embed] 未找到 DASHSCOPE_API_KEY，使用字符哈希占位向量（只有字面相似，没有语义）"
            );
            return Self::hash();
        };
        let base_url = std::env::var("KG_EMBED_BASE_URL")
            .unwrap_or_else(|_| DEFAULT_BASE_URL.to_string());
        let model = std::env::var("KG_EMBED_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());
        Self::api(base_url, api_key, model)
    }

    fn api(base_url: String, api_key: String, model: String) -> Self {
        let base_url = base_url.trim_end_matches('/').to_string();
        match reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
        {
            Ok(client) => Self {
                backend: Backend::Api {
                    client,
                    base_url,
                    api_key,
                    model,
                },
            },
            Err(err) => {
                eprintln!("[embed] 创建 HTTP 客户端失败，改用哈希向量：{err}");
                Self::hash()
            }
        }
    }

    /// 只使用字符哈希的占位实现（测试用，或没配 key 时兜底）。
    pub fn hash() -> Self {
        Self {
            backend: Backend::Hash,
        }
    }

    pub fn is_real(&self) -> bool {
        matches!(self.backend, Backend::Api { .. })
    }

    /// 界面显示用：当前向量来源。
    pub fn describe(&self) -> String {
        match &self.backend {
            Backend::Api { model, .. } => model.clone(),
            Backend::Hash => "字符哈希（占位）".to_string(),
        }
    }

    /// 把一段中文压成 768 维单位向量。
    ///
    /// 配置了 API 时网络失败会返回错误（不静默降级），避免把哈希向量和
    /// 语义向量混进同一个库、导致相似度失真。
    pub fn embed(&self, text: &str) -> Result<[f32; EMBED_DIM]> {
        match &self.backend {
            Backend::Hash => Ok(hash_embedding(text)),
            Backend::Api {
                client,
                base_url,
                api_key,
                model,
            } => {
                let url = format!("{base_url}/embeddings");
                let body = EmbedRequest {
                    model,
                    input: vec![text],
                    dimensions: EMBED_DIM,
                    encoding_format: "float",
                };
                let resp = client
                    .post(&url)
                    .bearer_auth(api_key)
                    .json(&body)
                    .send()
                    .with_context(|| format!("请求 {url} 失败（检查网络或 BASE_URL）"))?;

                let status = resp.status();
                let raw = resp.text().context("读取 embedding 响应失败")?;
                if !status.is_success() {
                    bail!("embedding 接口返回 {status}：{}", snippet(&raw));
                }

                let parsed: EmbedResponse = serde_json::from_str(&raw)
                    .with_context(|| format!("解析 embedding 响应失败：{}", snippet(&raw)))?;
                let v = parsed
                    .data
                    .into_iter()
                    .next()
                    .context("embedding 响应里没有 data")?
                    .embedding;
                if v.len() != EMBED_DIM {
                    bail!(
                        "服务返回 {} 维向量，但知识库表是 {EMBED_DIM} 维。\
                         请确认 {model} 支持 dimensions={EMBED_DIM}，或重建库。",
                        v.len()
                    );
                }
                Ok(normalize(v))
            }
        }
    }
}

#[derive(Serialize)]
struct EmbedRequest<'a> {
    model: &'a str,
    input: Vec<&'a str>,
    dimensions: usize,
    encoding_format: &'a str,
}

#[derive(Deserialize)]
struct EmbedResponse {
    data: Vec<EmbedData>,
}

#[derive(Deserialize)]
struct EmbedData {
    embedding: Vec<f32>,
}

fn normalize(v: Vec<f32>) -> [f32; EMBED_DIM] {
    let mut out = [0.0f32; EMBED_DIM];
    out.copy_from_slice(&v);
    let norm = out.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in out.iter_mut() {
            *x /= norm;
        }
    }
    out
}

fn snippet(s: &str) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 200 {
        format!("{}…", flat.chars().take(200).collect::<String>())
    } else {
        flat
    }
}

/// 字符 unigram + bigram 的 hashing trick，确定性、零依赖。
///
/// 只保证「字面越像、向量越近」，不具备语义；没配 key 时用它兜底。
fn hash_embedding(text: &str) -> [f32; EMBED_DIM] {
    let mut v = [0.0f32; EMBED_DIM];
    let chars: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();

    for (i, c) in chars.iter().enumerate() {
        let mut b1 = [0u8; 4];
        let bytes = c.encode_utf8(&mut b1).as_bytes();
        let h = fnv1a(bytes);
        v[(h % EMBED_DIM as u64) as usize] += sign(h);

        if let Some(next) = chars.get(i + 1) {
            let mut b2 = [0u8; 4];
            let mut pair = Vec::with_capacity(8);
            pair.extend_from_slice(bytes);
            pair.extend_from_slice(next.encode_utf8(&mut b2).as_bytes());
            let h2 = fnv1a(&pair);
            v[(h2 % EMBED_DIM as u64) as usize] += 0.5 * sign(h2);
        }
    }

    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
    v
}

fn sign(h: u64) -> f32 {
    if h & (1 << 63) == 0 {
        1.0
    } else {
        -1.0
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}


#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    /// 起一个只回一次的本地 HTTP 服务，返回 base_url。
    /// `check` 用来断言请求内容（在服务端线程里执行）。
    fn mock_server<F>(status: u16, body: String, check: F) -> String
    where
        F: Fn(&str) + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = vec![0u8; 65536];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            check(&req);
            let resp = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
            let _ = stream.flush();
        });
        format!("http://{addr}/v1")
    }

    fn json_vec(dim: usize) -> String {
        let items: Vec<String> = (0..dim)
            .map(|i| match i {
                0 => "3.0".to_string(),
                1 => "4.0".to_string(),
                _ => "0.0".to_string(),
            })
            .collect();
        format!("{{\"data\":[{{\"embedding\":[{}]}}]}}", items.join(","))
    }

    #[test]
    fn api_request_shape_and_parse() {
        let base = mock_server(200, json_vec(EMBED_DIM), |req| {
            assert!(
                req.to_lowercase().starts_with("post /v1/embeddings"),
                "req={req}"
            );
            assert!(req.contains("\"dimensions\":768"), "req={req}");
            assert!(req.contains("\"model\":\"text-embedding-v4\""), "req={req}");
            assert!(req.contains("\"input\":[\"导数\"]"), "req={req}");
            assert!(
                req.to_lowercase().contains("authorization: bearer test-key"),
                "req={req}"
            );
        });

        let e = Embedder::api(base, "test-key".into(), "text-embedding-v4".into());
        assert!(e.is_real());
        let v = e.embed("导数").unwrap();
        assert!((v[0] - 0.6).abs() < 1e-6, "v0={}", v[0]);
        assert!((v[1] - 0.8).abs() < 1e-6, "v1={}", v[1]);
    }

    #[test]
    fn api_error_status_is_reported() {
        let base = mock_server(401, "{\"error\":{\"message\":\"invalid api key\"}}".into(), |_| {});
        let e = Embedder::api(base, "bad".into(), "text-embedding-v4".into());
        let err = e.embed("导数").unwrap_err().to_string();
        assert!(err.contains("401"), "err={err}");
    }

    #[test]
    fn dimension_mismatch_is_rejected() {
        let base = mock_server(200, json_vec(3), |_| {});
        let e = Embedder::api(base, "k".into(), "text-embedding-v4".into());
        let err = e.embed("导数").unwrap_err().to_string();
        assert!(err.contains("768"), "err={err}");
    }

    #[test]
    fn hash_mode_is_deterministic() {
        let e = Embedder::hash();
        assert!(!e.is_real());
        assert_eq!(e.describe(), "字符哈希（占位）");
        let a = e.embed("导数 高数 变化率").unwrap();
        let b = e.embed("导数 高数 变化率").unwrap();
        let c = e.embed("极限 高数 趋近").unwrap();
        assert_eq!(a, b);
        assert_ne!(a, c);
        let norm = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5, "norm={norm}");
    }

    #[test]
    fn no_key_falls_back_to_hash() {
        if std::env::var("DASHSCOPE_API_KEY").is_ok()
            || std::env::var("KG_EMBED_API_KEY").is_ok()
        {
            return; // 本机配了 key 时跳过（会真的发请求）
        }
        let e = Embedder::from_env();
        assert!(!e.is_real());
    }
}
