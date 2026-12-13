//! 公式渲染：用 ratex（KaTeX 的 Rust 移植）把 LaTeX 排成 SVG，再光栅化成
//! egui 纹理，按 (公式, DPI) 缓存。行内小公式用 Unicode 近似，避免一行文字
//! 里嵌图片带来的排版问题。

use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, Result};
use eframe::egui;
use egui::{ColorImage, TextureHandle, TextureOptions};

use crate::theme::palette;

pub struct MathRenderer {
    cache: HashMap<String, TextureHandle>,
    failed: HashSet<String>,
}

impl MathRenderer {
    pub fn new() -> Self {
        Self {
            cache: HashMap::new(),
            failed: HashSet::new(),
        }
    }

    pub fn texture(
        &mut self,
        ctx: &egui::Context,
        tex: &str,
        pixels_per_point: f32,
    ) -> Option<&TextureHandle> {
        let key = format!(
            "{tex}|{:.2}|{}",
            pixels_per_point,
            if crate::theme::is_dark() { "d" } else { "l" }
        );
        if self.failed.contains(&key) {
            return None;
        }
        if !self.cache.contains_key(&key) {
            match render_image(tex, pixels_per_point) {
                Ok(image) => {
                    let handle = ctx.load_texture(&key, image, TextureOptions::LINEAR);
                    self.cache.insert(key.clone(), handle);
                }
                Err(err) => {
                    eprintln!("[math] 渲染失败：{err:#}");
                    self.failed.insert(key);
                    return None;
                }
            }
        }
        self.cache.get(&key)
    }
}

/// 把 `$$...$$` 的 LaTeX 渲染成 RGBA 位图。
pub fn render_image(tex: &str, pixels_per_point: f32) -> Result<ColorImage> {
    let nodes = ratex_parser::parse(tex).map_err(|e| anyhow!("公式解析失败：{e:?}"))?;
    let layout = ratex_layout::layout(&nodes, &ratex_layout::LayoutOptions::default());
    let display = ratex_layout::to_display_list(&layout);

    let font_size = 15.0f64 * pixels_per_point as f64;
    let svg = ratex_svg::render_to_svg(
        &display,
        &ratex_svg::SvgOptions {
            font_size,
            padding: 6.0f64 * pixels_per_point as f64,
            embed_glyphs: true,
            ..Default::default()
        },
    );

    let tree = resvg::usvg::Tree::from_str(
        &svg,
        &resvg::usvg::Options::default(),
        &resvg::usvg::Resolvers::default(),
    )?;
    let size = tree.size();
    let width = size.width().ceil().max(1.0) as u32;
    let height = size.height().ceil().max(1.0) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| anyhow!("创建位图失败（{width}×{height}）"))?;

    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );

    // ratex 字形是黑色；深色界面下统一改成主题的浅色字，保留抗锯齿 alpha
    let ink = palette::ink();
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for px in pixmap.data().as_chunks::<4>().0 {
        rgba.extend_from_slice(&[ink.r(), ink.g(), ink.b(), px[3]]);
    }
    Ok(ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &rgba,
    ))
}

/// 行内公式的 Unicode 近似：希腊字母、常用运算符、上下标、简单分式/根式。
pub fn inline_math_text(tex: &str) -> String {
    let chars: Vec<char> = tex.chars().collect();
    let mut out = String::new();
    let mut i = 0;

    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 1;
                if i >= chars.len() {
                    break;
                }
                if chars[i].is_ascii_alphabetic() {
                    let start = i;
                    while i < chars.len() && chars[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                    let cmd: String = chars[start..i].iter().collect();
                    match cmd.as_str() {
                        "frac" => {
                            let (a, next) = take_group(&chars, i);
                            let (b, next2) = take_group(&chars, next);
                            out.push_str(&format!(
                                "{}/{}",
                                inline_math_text(&a),
                                inline_math_text(&b)
                            ));
                            i = next2;
                        }
                        "sqrt" => {
                            let (a, next) = take_group(&chars, i);
                            out.push_str(&format!("√({})", inline_math_text(&a)));
                            i = next;
                        }
                        "text" | "mathrm" | "mathbf" | "operatorname" => {
                            let (a, next) = take_group(&chars, i);
                            out.push_str(&a);
                            i = next;
                        }
                        "left" | "right" | "big" | "Big" | "bigg" | "Bigg" => {}
                        "quad" | "qquad" => out.push(' '),
                        "," | ";" | ":" | " " | "!" => out.push(' '),
                        _ => {
                            if let Some(sym) = symbol(&cmd) {
                                out.push_str(sym);
                            } else {
                                out.push('\\');
                                out.push_str(&cmd);
                            }
                        }
                    }
                } else {
                    match chars[i] {
                        '{' | '}' | '%' | '&' | '_' | '#' => out.push(chars[i]),
                        ' ' => out.push(' '),
                        other => out.push(other),
                    }
                    i += 1;
                }
            }
            '^' | '_' => {
                let superscript = chars[i] == '^';
                i += 1;
                let (content, next) = take_arg(&chars, i);
                out.push_str(&map_script(&content, superscript));
                i = next;
            }
            '{' | '}' => i += 1,
            '~' => {
                out.push(' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }

    out.trim().to_string()
}

fn symbol(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        // 希腊字母
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "epsilon" => "ε",
        "varepsilon" => "ε",
        "zeta" => "ζ",
        "eta" => "η",
        "theta" => "θ",
        "vartheta" => "ϑ",
        "iota" => "ι",
        "kappa" => "κ",
        "lambda" => "λ",
        "mu" => "μ",
        "nu" => "ν",
        "xi" => "ξ",
        "pi" => "π",
        "rho" => "ρ",
        "sigma" => "σ",
        "tau" => "τ",
        "upsilon" => "υ",
        "phi" => "φ",
        "varphi" => "φ",
        "chi" => "χ",
        "psi" => "ψ",
        "omega" => "ω",
        "Gamma" => "Γ",
        "Delta" => "Δ",
        "Theta" => "Θ",
        "Lambda" => "Λ",
        "Xi" => "Ξ",
        "Pi" => "Π",
        "Sigma" => "Σ",
        "Phi" => "Φ",
        "Psi" => "Ψ",
        "Omega" => "Ω",
        // 运算符 / 关系
        "to" | "rightarrow" => "→",
        "leftarrow" => "←",
        "Rightarrow" => "⇒",
        "Leftrightarrow" => "⇔",
        "le" | "leq" => "≤",
        "ge" | "geq" => "≥",
        "ne" | "neq" => "≠",
        "approx" => "≈",
        "equiv" => "≡",
        "sim" => "∼",
        "propto" => "∝",
        "times" => "×",
        "cdot" => "·",
        "pm" => "±",
        "mp" => "∓",
        "infty" => "∞",
        "in" => "∈",
        "notin" => "∉",
        "subset" => "⊂",
        "supset" => "⊃",
        "cup" => "∪",
        "cap" => "∩",
        "forall" => "∀",
        "exists" => "∃",
        "sum" => "∑",
        "prod" => "∏",
        "int" => "∫",
        "iint" => "∬",
        "oint" => "∮",
        "partial" => "∂",
        "nabla" => "∇",
        "ell" => "ℓ",
        "ldots" | "dots" => "…",
        "cdots" => "⋯",
        "angle" => "∠",
        "perp" => "⊥",
        "parallel" => "∥",
        "degree" => "°",
        "prime" => "′",
        "emptyset" => "∅",
        // 函数名
        "lim" => "lim",
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "arcsin" => "arcsin",
        "arccos" => "arccos",
        "arctan" => "arctan",
        "ln" => "ln",
        "log" => "log",
        "exp" => "exp",
        "max" => "max",
        "min" => "min",
        _ => return None,
    })
}

fn take_group(chars: &[char], mut i: usize) -> (String, usize) {
    while i < chars.len() && chars[i] == ' ' {
        i += 1;
    }
    if i >= chars.len() {
        return (String::new(), i);
    }
    if chars[i] != '{' {
        return (chars[i].to_string(), i + 1);
    }
    let start = i + 1;
    let mut depth = 1;
    i += 1;
    while i < chars.len() && depth > 0 {
        match chars[i] {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
        i += 1;
    }
    (chars[start..i.min(chars.len())].iter().collect(), (i + 1).min(chars.len()))
}

fn take_arg(chars: &[char], i: usize) -> (String, usize) {
    if i < chars.len() && chars[i] == '{' {
        take_group(chars, i)
    } else if i < chars.len() {
        (chars[i].to_string(), i + 1)
    } else {
        (String::new(), i)
    }
}

fn map_script(content: &str, superscript: bool) -> String {
    let inner = inline_math_text(content);
    let mut mapped = String::new();
    let mut ok = !inner.is_empty();
    for c in inner.chars() {
        let m = if superscript {
            sup_char(c)
        } else {
            sub_char(c)
        };
        match m {
            Some(s) => mapped.push(s),
            None => {
                ok = false;
                break;
            }
        }
    }
    if ok {
        mapped
    } else if superscript {
        format!("^({inner})")
    } else {
        format!("_({inner})")
    }
}

fn sup_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'n' => 'ⁿ',
        'i' => 'ⁱ',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        _ => return None,
    })
}

fn sub_char(c: char) -> Option<char> {
    Some(match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_conversion_covers_common_math() {
        assert_eq!(inline_math_text("\\alpha"), "α");
        assert_eq!(inline_math_text("x_0"), "x₀");
        assert_eq!(inline_math_text("x^2"), "x²");
        assert_eq!(inline_math_text("\\frac{a}{b}"), "a/b");
        assert_eq!(inline_math_text("\\sqrt{x}"), "√(x)");
        assert_eq!(inline_math_text("\\lim_{x\\to 0}"), "lim_(x→ 0)");
        assert_eq!(inline_math_text("f'(x)"), "f'(x)");
        assert_eq!(inline_math_text("\\int_0^1"), "∫₀¹");
    }

    #[test]
    fn display_math_renders_to_image() {
        let image = render_image("\\frac{\\sin x}{x}=1", 1.0).expect("应能渲染公式");
        let [w, h] = image.resolution();
        assert!(w > 10 && h > 10);
    }
}
