use std::collections::HashMap;

use serde::Serialize;

/// Memory classification for an inspected Rust binding.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct VarInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
    /// Human-readable hint, e.g. `"heap-allocated (owned)"`.
    pub ownership_hint: String,
    /// Short UI category: `"stack"`, `"heap"`, or `"borrow"`.
    pub memory_kind: String,
    /// Optional literal/preview value for display in the Stack/Heap diagram.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_preview: Option<String>,
    /// True if ownership of this non-Copy binding was moved to another variable.
    pub moved: bool,
    /// Destination variable name when `moved` is true.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    /// Active borrow relationship if this variable borrows another binding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub borrows_from: Option<String>,
    /// `"immutable"` or `"mutable"` when `borrows_from` is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub borrow_kind: Option<String>,
}

/// A move or borrow event detected in the last executed cell.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct OwnershipEvent {
    /// `"move"`, `"immutable_borrow"`, or `"mutable_borrow"`.
    pub kind: String,
    pub from: String,
    pub to: String,
    pub label: String,
}

/// Combined inspection snapshot returned by `/api/run` and `/api/vars`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct InspectionSnapshot {
    pub vars: Vec<VarInfo>,
    pub events: Vec<OwnershipEvent>,
}

/// Heuristic classifier that maps a Rust type string to `(ownership_hint, memory_kind)`.
pub fn classify_type(ty: &str) -> (&'static str, &'static str) {
    let t = ty.trim();

    if t.starts_with("&mut ") || t.starts_with("&mut\t") {
        return ("mutable borrow (reference)", "borrow");
    }
    if t.starts_with('&') {
        return ("immutable borrow (reference)", "borrow");
    }

    let base = t.split('<').next().unwrap_or(t).trim();
    match base {
        "String" | "Vec" | "Box" | "HashMap" | "BTreeMap" | "HashSet" | "BTreeSet" | "Rc"
        | "Arc" | "RefCell" | "Cell" | "VecDeque" | "LinkedList" | "BinaryHeap" | "PathBuf"
        | "OsString" => ("heap-allocated (owned)", "heap"),
        "i8" | "i16" | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32" | "u64"
        | "u128" | "usize" | "f32" | "f64" | "bool" | "char" | "()" => ("stack (Copy)", "stack"),
        _ if base.starts_with('[') && base.ends_with(']') => ("stack (array)", "stack"),
        _ if base.starts_with('(') && base.ends_with(')') => ("stack (tuple)", "stack"),
        _ => ("stack / owned", "stack"),
    }
}

/// Safely parses `evcxr`'s `:vars` table output into `Vec<VarInfo>`.
///
/// Expected format from `evcxr`:
/// ```text
/// >> Current variables:
///   x: Vec<i32>
///   name: String
/// ```
/// Never panics or fails on empty or unexpected lines.
#[allow(dead_code)]
pub fn parse_evcxr_vars(output: &str) -> Vec<VarInfo> {
    let mut vars = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.starts_with(">>")
            || line.starts_with("Current variables")
            || line.starts_with("---")
            || line.starts_with("===")
        {
            continue;
        }
        let Some((name_part, type_part)) = line.split_once(':') else {
            continue;
        };
        let name = name_part
            .trim()
            .strip_prefix("let ")
            .unwrap_or(name_part.trim())
            .trim();
        let ty = type_part.trim();
        if !is_ident(name) || ty.is_empty() {
            continue;
        }
        let (hint, kind) = classify_type(ty);
        vars.push(VarInfo {
            name: name.to_string(),
            ty: ty.to_string(),
            ownership_hint: hint.to_string(),
            memory_kind: kind.to_string(),
            value_preview: None,
            moved: false,
            moved_to: None,
            borrows_from: None,
            borrow_kind: None,
        });
    }
    vars
}

/// Combines live `(name, type)` bindings reported directly by `evcxr` with
/// lightweight move/borrow detection from the last executed cell.
#[allow(dead_code)]
pub fn analyze_with_live_vars(code: &str, live_vars: &[(String, String)]) -> InspectionSnapshot {
    let heuristic = analyze_code(code);
    if live_vars.is_empty() {
        return heuristic;
    }

    let mut vars: Vec<VarInfo> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();

    for (name, ty) in live_vars {
        let (hint, kind) = classify_type(ty);
        let h_match = heuristic.vars.iter().find(|v| v.name == *name);
        let info = VarInfo {
            name: name.clone(),
            ty: ty.clone(),
            ownership_hint: hint.to_string(),
            memory_kind: kind.to_string(),
            value_preview: h_match.and_then(|v| v.value_preview.clone()),
            moved: h_match.is_some_and(|v| v.moved),
            moved_to: h_match.and_then(|v| v.moved_to.clone()),
            borrows_from: h_match.and_then(|v| v.borrows_from.clone()),
            borrow_kind: h_match.and_then(|v| v.borrow_kind.clone()),
        };
        seen.insert(name.clone(), vars.len());
        vars.push(info);
    }

    // Keep any moved source variable from the last cell so the move diagram remains visible.
    for hv in &heuristic.vars {
        if hv.moved && !seen.contains_key(&hv.name) {
            vars.push(hv.clone());
        }
    }

    InspectionSnapshot {
        vars,
        events: heuristic.events,
    }
}

/// Lightweight heuristic analyzer for Rust cell source code.
///
/// Extracts `let` bindings, infers common types, and detects non-Copy moves (`let b = a;`)
/// and borrows (`&a`, `&mut a`) so the Inspector Sidebar and Memory View work immediately
/// even before swapping the executor to `evcxr`.
pub fn analyze_code(code: &str) -> InspectionSnapshot {
    let mut vars: Vec<VarInfo> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    let mut events: Vec<OwnershipEvent> = Vec::new();

    for raw_line in code.lines() {
        let line = strip_line_comment(raw_line).trim();
        let Some(rest) = line.strip_prefix("let ") else {
            continue;
        };
        let rest = rest.trim().strip_prefix("mut ").unwrap_or(rest.trim()).trim();
        let Some((lhs, rhs_full)) = rest.split_once('=') else {
            continue;
        };

        let rhs = rhs_full.trim().trim_end_matches(';').trim();
        let (name_raw, explicit_ty) = match lhs.split_once(':') {
            Some((n, t)) => (n.trim(), Some(t.trim())),
            None => (lhs.trim(), None),
        };
        if !is_ident(name_raw) {
            continue;
        }

        let name = name_raw.to_string();
        let mut borrows_from: Option<String> = None;
        let mut borrow_kind: Option<String> = None;
        let mut value_preview: Option<String> = Some(truncate_preview(rhs, 32));

        // Infer type (explicit annotation takes priority)
        let ty = if let Some(ann) = explicit_ty {
            // Still check for borrows on the RHS even when the type is annotated.
            if let Some((target, kind)) = detect_borrow(rhs) {
                if index_by_name.contains_key(&target) {
                    borrows_from = Some(target.clone());
                    borrow_kind = Some(kind.to_string());
                    events.push(OwnershipEvent {
                        kind: if kind == "mutable" {
                            "mutable_borrow".to_string()
                        } else {
                            "immutable_borrow".to_string()
                        },
                        from: target.clone(),
                        to: name.clone(),
                        label: if kind == "mutable" {
                            format!("mutable borrow: {name} → &mut {target}")
                        } else {
                            format!("immutable borrow: {name} → &{target}")
                        },
                    });
                }
            }
            ann.to_string()
        } else if let Some((target, kind)) = detect_borrow(rhs) {
            if let Some(&target_idx) = index_by_name.get(&target) {
                let target_ty = vars[target_idx].ty.clone();
                borrows_from = Some(target.clone());
                borrow_kind = Some(kind.to_string());
                value_preview = Some(if kind == "mutable" {
                    format!("&mut {target}")
                } else {
                    format!("&{target}")
                });
                events.push(OwnershipEvent {
                    kind: if kind == "mutable" {
                        "mutable_borrow".to_string()
                    } else {
                        "immutable_borrow".to_string()
                    },
                    from: target.clone(),
                    to: name.clone(),
                    label: if kind == "mutable" {
                        format!("mutable borrow: {name} → &mut {target}")
                    } else {
                        format!("immutable borrow: {name} → &{target}")
                    },
                });
                if kind == "mutable" {
                    format!("&mut {target_ty}")
                } else {
                    format!("&{target_ty}")
                }
            } else {
                infer_type(rhs)
            }
        } else if is_ident(rhs) {
            if let Some(&src_idx) = index_by_name.get(rhs) {
                let src_ty = vars[src_idx].ty.clone();
                let src_kind = vars[src_idx].memory_kind.clone();
                value_preview = vars[src_idx].value_preview.clone();
                if src_kind == "heap" && !vars[src_idx].moved {
                    vars[src_idx].moved = true;
                    vars[src_idx].moved_to = Some(name.clone());
                    events.push(OwnershipEvent {
                        kind: "move".to_string(),
                        from: rhs.to_string(),
                        to: name.clone(),
                        label: format!("Ownership moved: {rhs} → {name}"),
                    });
                }
                src_ty
            } else {
                infer_type(rhs)
            }
        } else {
            infer_type(rhs)
        };

        // Also detect `let b = a;` when explicit type annotation was provided on a heap move.
        if explicit_ty.is_some() && is_ident(rhs) {
            if let Some(&src_idx) = index_by_name.get(rhs) {
                if vars[src_idx].memory_kind == "heap" && !vars[src_idx].moved {
                    vars[src_idx].moved = true;
                    vars[src_idx].moved_to = Some(name.clone());
                    events.push(OwnershipEvent {
                        kind: "move".to_string(),
                        from: rhs.to_string(),
                        to: name.clone(),
                        label: format!("Ownership moved: {rhs} → {name}"),
                    });
                }
            }
        }

        let (hint, kind) = classify_type(&ty);
        let info = VarInfo {
            name: name.clone(),
            ty,
            ownership_hint: hint.to_string(),
            memory_kind: kind.to_string(),
            value_preview,
            moved: false,
            moved_to: None,
            borrows_from,
            borrow_kind,
        };

        if let Some(&existing_idx) = index_by_name.get(&name) {
            vars[existing_idx] = info;
        } else {
            index_by_name.insert(name, vars.len());
            vars.push(info);
        }
    }

    InspectionSnapshot { vars, events }
}

fn infer_type(expr: &str) -> String {
    let e = expr.trim();
    if e.starts_with("String::from(")
        || e.starts_with("String::new(")
        || e.starts_with("format!(")
        || e.ends_with(".to_string()")
        || e.ends_with(".to_owned()")
    {
        return "String".to_string();
    }
    if e.starts_with("vec![") || e.starts_with("Vec::new(") || e.starts_with("Vec::with_capacity(")
    {
        return infer_vec_type(e);
    }
    if e.starts_with("Box::new(") {
        return "Box<_>".to_string();
    }
    if e.starts_with("HashMap::new(") || e.starts_with("HashMap::from(") {
        return "HashMap<_, _>".to_string();
    }
    if e.starts_with("BTreeMap::new(") || e.starts_with("BTreeMap::from(") {
        return "BTreeMap<_, _>".to_string();
    }
    if e.starts_with("HashSet::new(") {
        return "HashSet<_>".to_string();
    }
    if e.starts_with("Rc::new(") {
        return "Rc<_>".to_string();
    }
    if e.starts_with("Arc::new(") {
        return "Arc<_>".to_string();
    }
    if let Some(idx) = e.find(".collect::<") {
        let after = &e[idx + ".collect::<".len()..];
        if let Some(end) = after.find(">()") {
            return after[..end].trim().to_string();
        }
    }
    if e.starts_with('"') && e.ends_with('"') {
        return "&str".to_string();
    }
    if e == "true" || e == "false" {
        return "bool".to_string();
    }
    if e.starts_with('\'') && e.ends_with('\'') && e.chars().count() <= 4 {
        return "char".to_string();
    }
    if e.starts_with('[') && e.ends_with(']') {
        let inner = &e[1..e.len() - 1];
        let count = if inner.trim().is_empty() {
            0
        } else {
            inner.split(',').count()
        };
        let first = inner.split(',').next().unwrap_or("").trim();
        let elem_ty = infer_scalar(first);
        return format!("[{elem_ty}; {count}]");
    }
    infer_scalar(e)
}

fn infer_vec_type(expr: &str) -> String {
    if let (Some(start), Some(end)) = (expr.find("vec!["), expr.rfind(']')) {
        let inner = expr[start + 5..end].trim();
        if !inner.is_empty() {
            let first = inner.split(',').next().unwrap_or("").trim();
            return format!("Vec<{}>", infer_scalar(first));
        }
    }
    "Vec<_>".to_string()
}

fn infer_scalar(expr: &str) -> String {
    let e = expr.trim();
    if e.starts_with('"') && e.ends_with('"') {
        return "&str".to_string();
    }
    if e == "true" || e == "false" {
        return "bool".to_string();
    }
    if e.starts_with('\'') && e.ends_with('\'') {
        return "char".to_string();
    }
    let clean = e.replace('_', "");
    if clean.parse::<i64>().is_ok() {
        return "i32".to_string();
    }
    if clean.parse::<f64>().is_ok() && clean.contains('.') {
        return "f64".to_string();
    }
    if e.contains(".sum()") {
        return "i32".to_string();
    }
    if e.contains(".len()") {
        return "usize".to_string();
    }
    "_".to_string()
}

fn detect_borrow(rhs: &str) -> Option<(String, &'static str)> {
    let r = rhs.trim();
    if let Some(after) = r.strip_prefix("&mut ") {
        let target = after.trim().trim_end_matches(';').trim();
        if is_ident(target) {
            return Some((target.to_string(), "mutable"));
        }
    } else if let Some(after) = r.strip_prefix('&') {
        let target = after.trim().trim_end_matches(';').trim();
        if is_ident(target) {
            return Some((target.to_string(), "immutable"));
        }
    }
    None
}

fn strip_line_comment(line: &str) -> &str {
    let mut in_string = false;
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            b'/' if !in_string && i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                return &line[..i];
            }
            _ => {}
        }
        i += 1;
    }
    line
}

fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn truncate_preview(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max_chars - 1).collect();
        format!("{prefix}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_types() {
        assert_eq!(classify_type("i32"), ("stack (Copy)", "stack"));
        assert_eq!(classify_type("String"), ("heap-allocated (owned)", "heap"));
        assert_eq!(classify_type("Vec<i32>"), ("heap-allocated (owned)", "heap"));
        assert_eq!(classify_type("&str"), ("immutable borrow (reference)", "borrow"));
        assert_eq!(
            classify_type("&mut Vec<i32>"),
            ("mutable borrow (reference)", "borrow")
        );
    }

    #[test]
    fn parses_evcxr_vars_safely() {
        assert!(parse_evcxr_vars("").is_empty());
        assert!(parse_evcxr_vars("unexpected output without colons").is_empty());

        let sample = ">> Current variables:\n  x: Vec<i32>\n  s: &str\n  n: usize\n";
        let vars = parse_evcxr_vars(sample);
        assert_eq!(vars.len(), 3);
        assert_eq!(vars[0].name, "x");
        assert_eq!(vars[0].memory_kind, "heap");
        assert_eq!(vars[1].memory_kind, "borrow");
        assert_eq!(vars[2].memory_kind, "stack");
    }

    #[test]
    fn detects_move_and_borrow() {
        let code = r#"
            let s1 = String::from("hello");
            let s2 = s1;
            let nums = vec![1, 2, 3];
            let r = &nums;
            let count = 42;
        "#;
        let snap = analyze_code(code);
        let s1 = snap.vars.iter().find(|v| v.name == "s1").unwrap();
        let s2 = snap.vars.iter().find(|v| v.name == "s2").unwrap();
        let r = snap.vars.iter().find(|v| v.name == "r").unwrap();
        let count = snap.vars.iter().find(|v| v.name == "count").unwrap();

        assert!(s1.moved);
        assert_eq!(s1.moved_to.as_deref(), Some("s2"));
        assert_eq!(s2.ty, "String");
        assert_eq!(r.borrows_from.as_deref(), Some("nums"));
        assert_eq!(r.borrow_kind.as_deref(), Some("immutable"));
        assert_eq!(count.memory_kind, "stack");
        assert_eq!(snap.events.len(), 2);
    }

    #[test]
    fn detects_mutable_borrow_and_ignores_comments() {
        let code = r#"
            // let ghost = String::from("nope");
            let mut data = vec![1, 2];
            let mr = &mut data; // mutable ref
            let copy_val = 7;
            let copy_2 = copy_val;
        "#;
        let snap = analyze_code(code);
        assert!(snap.vars.iter().all(|v| v.name != "ghost"));
        let mr = snap.vars.iter().find(|v| v.name == "mr").unwrap();
        assert_eq!(mr.memory_kind, "borrow");
        assert_eq!(mr.borrow_kind.as_deref(), Some("mutable"));
        assert_eq!(mr.borrows_from.as_deref(), Some("data"));

        let copy_val = snap.vars.iter().find(|v| v.name == "copy_val").unwrap();
        assert!(!copy_val.moved, "Copy primitives should not be marked moved");
        assert!(snap.events.iter().any(|e| e.kind == "mutable_borrow"));
    }

    #[test]
    fn handles_shadowing_and_explicit_annotations() {
        let code = r#"
            let v: Vec<i32> = Vec::new();
            let v = 99;
            let flag: bool = true;
        "#;
        let snap = analyze_code(code);
        assert_eq!(snap.vars.len(), 2);
        let v = snap.vars.iter().find(|x| x.name == "v").unwrap();
        assert_eq!(v.ty, "i32");
        assert_eq!(v.memory_kind, "stack");
        let flag = snap.vars.iter().find(|x| x.name == "flag").unwrap();
        assert_eq!(flag.ty, "bool");
    }

    #[test]
    fn merges_live_vars_with_moved_bindings() {
        let code = r#"
            let s1 = String::from("hi");
            let s2 = s1;
        "#;
        let live = vec![("s2".to_string(), "String".to_string())];
        let snap = analyze_with_live_vars(code, &live);
        assert_eq!(snap.vars.len(), 2);
        assert!(snap.vars.iter().any(|v| v.name == "s1" && v.moved));
        assert!(snap.vars.iter().any(|v| v.name == "s2" && !v.moved));
    }

    #[test]
    fn classifies_arrays_tuples_and_smart_pointers() {
        assert_eq!(classify_type("[i32; 4]"), ("stack (array)", "stack"));
        assert_eq!(classify_type("(i32, bool)"), ("stack (tuple)", "stack"));
        assert_eq!(classify_type("Box<i32>"), ("heap-allocated (owned)", "heap"));
        assert_eq!(classify_type("HashMap<String, usize>"), ("heap-allocated (owned)", "heap"));
    }
}
