//! 按组提交 L2：这一组（S）新用到的名字，是不是只在留在本地的提交（U）里定义（计划
//! `2026-12-20-svn-group-commit-pr2.md` Task 4，spec §5.3）。只读，不拦：高置信的出警告（要用户勾
//! 「我确认没有依赖」），低置信的出提示。
//!
//! 记号：BASE 是基线，T = BASE + S，HEAD = BASE + S + U。
//!
//! 1. U 提供的名字 N_U：T 与 HEAD 不同的文件正是 U（含仅本地的提交）改过的文件。每个这样的文件里
//!    HEAD 版本有、T 版本没有的**定义**。
//! 2. S 新引用的名字 R_S：F 里每个文件 T 版本的**引用**减去 BASE 版本的。
//! 3. 候选 = R_S ∩ N_U。
//! 4. 置信度：一条 `git grep -o -w -F` 在 T 上数每个候选出现了几处，减去 S 自己新加的那几处
//!    （F 里每个文件 T 比 BASE 多出来的），剩下的是「别处还有几处同名」。S 自己新加了同名定义的也算一处
//!    （两组各加一个 `Refresh`，S 调的多半是自己的）。0 → 警告，否则 → 提示。

use crate::engine::git_cli::{run_git, run_git_code, run_git_code_bytes};
use crate::engine::svn_group_parse::{
    blobs_in_tree, lang_of, line_of, parse, read_blobs, Lang, Unchecked,
};
use crate::error::{GitError, Result};
use std::collections::{BTreeMap, BTreeSet};

/// 拼 `git grep -e …` 时一条命令行最多放多少字符。Windows 的上限是 32 767，留余量给 git 本身、
/// tree 与 pathspec。
pub const GREP_CMDLINE_BUDGET: usize = 24_000;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitRef {
    pub oid: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NameDependency {
    /// 名字本身（`NewFromB`）。
    pub name: String,
    /// 定义处的写法（`Util.NewFromB`），只用于显示。
    pub qualified: String,
    /// S 在 T 里新用到它的第一处。
    pub used_in: String,
    pub used_line: u32,
    /// 定义它的文件（HEAD 里）。
    pub defined_in: String,
    /// 加它的那个留在本地的提交。只有高置信的才查，低置信的为 None；查不到也是 None。
    pub defined_by: Option<CommitRef>,
    /// T 里除 S 新加的之外还有几处同名，S 自己新定义了它时再加 1（0 = 高置信）。
    pub elsewhere: u32,
}

impl NameDependency {
    /// 提交时核对用的键：与前端 `warningKey` 一致。
    pub fn key(&self) -> String {
        format!("{}\0{}", self.name, self.used_in)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamesReport {
    pub warnings: Vec<NameDependency>,
    pub hints: Vec<NameDependency>,
    pub unchecked: Vec<Unchecked>,
}

/// 定义名 → 定义处的写法（第一处）。
pub type Defs = BTreeMap<String, String>;
/// 引用名 → 第一处的行号（1 起）。
pub type Refs = BTreeMap<String, u32>;

fn text(n: tree_sitter::Node, src: &[u8]) -> String {
    String::from_utf8_lossy(&src[n.byte_range()]).to_string()
}

/// 一个名字节点里真正的名字：`a.b.c` 的最后一段、`B:Show` 的 `Show`、裸 identifier 本身。
fn last_segment(n: tree_sitter::Node) -> Option<tree_sitter::Node> {
    match n.kind() {
        "identifier" => Some(n),
        "dot_index_expression" => n.child_by_field_name("field"),
        "method_index_expression" => n.child_by_field_name("method"),
        _ => None,
    }
}

/// 抽定义与引用。`def_ids`：定义名那几个节点（按起始字节），引用时跳过它们。
fn collect(lang: Lang, src: &[u8]) -> Option<(Defs, Refs)> {
    let tree = parse(lang, src)?;
    let root = tree.root_node();
    let mut defs = Defs::new();
    let mut def_ids: BTreeSet<usize> = BTreeSet::new();
    let mut add_def =
        |name_node: tree_sitter::Node, qualified: tree_sitter::Node, defs: &mut Defs| {
            def_ids.insert(name_node.start_byte());
            defs.entry(text(name_node, src))
                .or_insert_with(|| text(qualified, src));
        };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match lang {
            Lang::Lua => lua_def(n, root, &mut |a, b| add_def(a, b, &mut defs)),
            Lang::CSharp => csharp_def(n, &mut |a, b| add_def(a, b, &mut defs)),
        }
        let mut c = n.walk();
        let kids: Vec<_> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    let mut refs = Refs::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "identifier" && !def_ids.contains(&n.start_byte()) {
            refs.entry(text(n, src))
                .or_insert_with(|| line_of(n.start_position().row));
        }
        let mut c = n.walk();
        let kids: Vec<_> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    Some((defs, refs))
}

/// Lua 的定义：`function` 的名字（含 `local function`、`M.f`、`M:f`）；**文件顶层**的 `local x = …`
/// 与全局赋值（`G = …`、`t.k = …`）左侧；表构造里 `key = …` 的键。
fn lua_def<'t>(
    n: tree_sitter::Node<'t>,
    root: tree_sitter::Node<'t>,
    add: &mut dyn FnMut(tree_sitter::Node<'t>, tree_sitter::Node<'t>),
) {
    let top = n.parent().is_some_and(|p| p.id() == root.id());
    match n.kind() {
        "function_declaration" => {
            if let Some(name) = n.child_by_field_name("name") {
                if let Some(seg) = last_segment(name) {
                    add(seg, name);
                }
            }
        }
        "variable_declaration" if top => {
            for list in descendants_of_kind(n, "variable_list") {
                for v in named_children_by_field(list, "name") {
                    if let Some(seg) = last_segment(v) {
                        add(seg, v);
                    }
                }
            }
        }
        "assignment_statement" if top => {
            if let Some(list) = first_child_of_kind(n, "variable_list") {
                for v in named_children_by_field(list, "name") {
                    if let Some(seg) = last_segment(v) {
                        add(seg, v);
                    }
                }
            }
        }
        "field" => {
            if let Some(k) = n.child_by_field_name("name") {
                if k.kind() == "identifier" {
                    add(k, k);
                }
            }
        }
        _ => {}
    }
}

/// C# 的定义：类型、方法、属性、字段、事件、枚举成员的名字。
fn csharp_def<'t>(
    n: tree_sitter::Node<'t>,
    add: &mut dyn FnMut(tree_sitter::Node<'t>, tree_sitter::Node<'t>),
) {
    match n.kind() {
        "class_declaration"
        | "struct_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "record_declaration"
        | "delegate_declaration"
        | "method_declaration"
        | "property_declaration"
        | "event_declaration"
        | "enum_member_declaration" => {
            if let Some(name) = n.child_by_field_name("name") {
                if name.kind() == "identifier" {
                    add(name, name);
                }
            }
        }
        "field_declaration" | "event_field_declaration" => {
            for d in descendants_of_kind(n, "variable_declarator") {
                if let Some(name) = d.child_by_field_name("name") {
                    add(name, name);
                }
            }
        }
        _ => {}
    }
}

fn first_child_of_kind<'t>(n: tree_sitter::Node<'t>, kind: &str) -> Option<tree_sitter::Node<'t>> {
    let mut c = n.walk();
    let found = n.children(&mut c).find(|k| k.kind() == kind);
    found
}

/// `n` 下面（不含 `n`）所有 `kind` 节点，不进入函数体：`local x = function() local y end` 里的 `y`
/// 不是文件顶层的定义。
fn descendants_of_kind<'t>(n: tree_sitter::Node<'t>, kind: &str) -> Vec<tree_sitter::Node<'t>> {
    let mut out = Vec::new();
    let mut stack: Vec<tree_sitter::Node<'t>> = Vec::new();
    let mut c = n.walk();
    stack.extend(n.children(&mut c));
    while let Some(x) = stack.pop() {
        if x.kind() == kind {
            out.push(x);
            continue;
        }
        if matches!(
            x.kind(),
            "function_definition" | "block" | "expression_list"
        ) {
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.children(&mut c));
    }
    out
}

fn named_children_by_field<'t>(
    n: tree_sitter::Node<'t>,
    field: &str,
) -> Vec<tree_sitter::Node<'t>> {
    let mut c = n.walk();
    let v: Vec<_> = n.children_by_field_name(field, &mut c).collect();
    v
}

/// 一段内容自己定义的名字，**不含用到同名东西的定义**：`local X = Util.X`、`public Data Data { get; set; }`、
/// `function M.X() return Util.X() end` 用的正是别处的，不算自己有。判断方法是定义的其余部分（类型、值、函数体）
/// 又出现了同名。递归函数因此也不算，多出一条警告，方向是多提醒。类型声明不看里面：构造函数与类同名。
fn own_defs(lang: Lang, src: &[u8]) -> BTreeSet<String> {
    let mut own = BTreeSet::new();
    let Some(tree) = parse(lang, src) else {
        return own;
    };
    let root = tree.root_node();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let mut add = |seg: tree_sitter::Node, _: tree_sitter::Node| {
            let name = text(seg, src);
            let is_type = matches!(
                n.kind(),
                "class_declaration"
                    | "struct_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            );
            if is_type || !mentions(n, seg.start_byte(), &name, src) {
                own.insert(name);
            }
        };
        match lang {
            Lang::Lua => lua_def(n, root, &mut add),
            Lang::CSharp => csharp_def(n, &mut add),
        }
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
    }
    own
}

/// `n` 里除了起始字节是 `skip` 的那个，还有没有叫 `name` 的 identifier。
fn mentions(n: tree_sitter::Node, skip: usize, name: &str, src: &[u8]) -> bool {
    let mut stack = vec![n];
    while let Some(x) = stack.pop() {
        if x.kind() == "identifier" && x.start_byte() != skip && text(x, src) == name {
            return true;
        }
        let mut c = x.walk();
        stack.extend(x.children(&mut c));
    }
    false
}

/// 一段内容的定义与引用。解析不了（超过上限）返回 None。
pub fn defs_and_refs(lang: Lang, src: &[u8]) -> Option<(Defs, Refs)> {
    collect(lang, src)
}

/// `git grep -z -o` 的输出（`<tree>:<path>\0<名字>\n` 一行一个匹配）→ （路径，名字）的出现次数。
pub fn parse_grep(tree: &str, out: &[u8]) -> Result<BTreeMap<(String, String), u32>> {
    let bad = || GitError::new("svn_group_names", "git grep 的输出读不懂".to_string());
    let prefix = format!("{tree}:");
    let mut counts = BTreeMap::new();
    let mut rest = out;
    while !rest.is_empty() {
        let r = rest.strip_prefix(prefix.as_bytes()).ok_or_else(bad)?;
        let nul = r.iter().position(|b| *b == 0).ok_or_else(bad)?;
        let path = String::from_utf8_lossy(&r[..nul]).to_string();
        let r = &r[nul + 1..];
        let nl = r.iter().position(|b| *b == b'\n').ok_or_else(bad)?;
        let name = String::from_utf8_lossy(&r[..nl]).to_string();
        *counts.entry((path, name)).or_insert(0) += 1;
        rest = &r[nl + 1..];
    }
    Ok(counts)
}

/// 把名字切成一批批，每批拼成 `-e 名字` 放得进 `budget` 个字符。空输入零批。
pub fn name_batches(names: &[&str], budget: usize) -> Vec<Vec<String>> {
    let mut batches: Vec<Vec<String>> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut used = 0;
    for n in names {
        // `-e` 两个字符、两个空格、一对引号
        let cost = n.encode_utf16().count() + 6;
        if !cur.is_empty() && used + cost > budget {
            batches.push(std::mem::take(&mut cur));
            used = 0;
        }
        cur.push((*n).to_string());
        used += cost;
    }
    if !cur.is_empty() {
        batches.push(cur);
    }
    batches
}

/// 在 `tree` 上数 `names` 各自出现在哪些文件、几处。`paths` 为空时查 `.lua` / `.cs` 全部（大小写不敏感），
/// 否则只查这几个路径（按字面）。退出码 1（没匹配）是空结果；其他非 0 是错误。
fn grep_counts(
    repo: &str,
    tree: &str,
    names: &[&str],
    paths: &[String],
    budget: usize,
) -> Result<BTreeMap<(String, String), u32>> {
    let mut all = BTreeMap::new();
    let pathspecs: Vec<String> = if paths.is_empty() {
        vec![":(icase)*.lua".into(), ":(icase)*.cs".into()]
    } else {
        paths.iter().map(|p| format!(":(literal){p}")).collect()
    };
    let spent: usize = pathspecs.iter().map(|p| p.encode_utf16().count() + 3).sum();
    for batch in name_batches(names, budget.saturating_sub(spent).max(1)) {
        // 显式关掉会改输出形状的用户配置（`grep.lineNumber`、`grep.column`、`color.grep`）：多出来的行号
        // 字段会被当成名字的一部分，所有候选都数成 0 处、全变成警告（独立 review 第 1 条）。`-I`：二进制文件
        // 匹配时 git 打一行 `Binary file … matches`，不是这里认的形状（第 3 条）
        let mut args: Vec<String> = vec![
            "grep".into(),
            "-z".into(),
            "-o".into(),
            "-w".into(),
            "-F".into(),
            "-I".into(),
            "--no-line-number".into(),
            "--no-column".into(),
            "--no-color".into(),
        ];
        for n in &batch {
            args.push("-e".into());
            args.push(n.clone());
        }
        args.push(tree.into());
        args.push("--".into());
        args.extend(pathspecs.iter().cloned());
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let (code, out) = run_git_code_bytes(repo, &argv)?;
        match code {
            0 => {
                for (k, v) in parse_grep(tree, &out)? {
                    *all.entry(k).or_insert(0) += v;
                }
            }
            1 => {}
            other => {
                return Err(GitError::new(
                    "svn_group_names",
                    format!("git grep 退出 {other}"),
                ))
            }
        }
    }
    Ok(all)
}

/// `git diff-tree` 列出两棵树之间不同的文件（只要路径）。
fn changed_paths(repo: &str, a: &str, b: &str) -> Result<Vec<String>> {
    let out = run_git(
        repo,
        &["diff-tree", "-r", "-z", "--no-renames", "--name-only", a, b],
    )?;
    Ok(out
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect())
}

/// L2 的输入。`files` 是 F 的路径（已按白名单与 PR1 的预检过滤过）。
pub struct NamesInput<'a> {
    pub baseline: &'a str,
    pub head: &'a str,
    pub target_tree: &'a str,
    pub files: &'a [String],
    /// S 的提交：找「是谁定义的」时跳过它们。
    pub selected: &'a [String],
    /// 白名单过滤：给一组路径，返回在白名单里的那些。
    pub inside: &'a dyn Fn(&[String]) -> Result<BTreeSet<String>>,
}

/// L2 入口。查不成的部分写进 `unchecked`，不报错（L2 不拦）；只有读对象这一类本该成功的失败才返回 `Err`。
/// 白名单过滤失败也算「没查成」：L2 只是提醒，不能因为它让预检和锁内重算整个失败（独立 review 第 8 条）。
pub fn check_names(repo: &str, input: &NamesInput) -> Result<NamesReport> {
    check_names_with_budget(repo, input, GREP_CMDLINE_BUDGET)
}

/// [`check_names`]，grep 每批的命令行预算可调（测试分批用）。
pub fn check_names_with_budget(
    repo: &str,
    input: &NamesInput,
    budget: usize,
) -> Result<NamesReport> {
    let mut report = NamesReport::default();
    let mut too_big: Vec<String> = Vec::new();
    let unchecked = |reason: String, files: Vec<String>| Unchecked {
        layer: "names".into(),
        reason,
        files,
    };

    // 1. N_U
    let u_files: Vec<String> = changed_paths(repo, input.target_tree, input.head)?
        .into_iter()
        .filter(|p| lang_of(p).is_some())
        .collect();
    let u_files: Vec<String> = match (input.inside)(&u_files) {
        Ok(inside) => u_files.into_iter().filter(|p| inside.contains(p)).collect(),
        Err(e) => {
            report.unchecked.push(unchecked(
                format!("核对白名单失败了（{}），名字依赖没查", e.message),
                Vec::new(),
            ));
            return Ok(report);
        }
    };
    let mut provided: BTreeMap<String, (String, String)> = BTreeMap::new(); // 名字 → (文件, 写法)
    if !u_files.is_empty() {
        let refs: Vec<&str> = u_files.iter().map(String::as_str).collect();
        let in_t = blobs_in_tree(repo, input.target_tree, &refs)?;
        let in_head = blobs_in_tree(repo, input.head, &refs)?;
        let mut oids: Vec<Option<&str>> = Vec::new();
        for p in &u_files {
            oids.push(in_head.get(p).map(String::as_str));
            oids.push(in_t.get(p).map(String::as_str));
        }
        let blobs = read_blobs(repo, &oids)?;
        for (i, p) in u_files.iter().enumerate() {
            let Some(lang) = lang_of(p) else { continue };
            let Some(head_src) = &blobs[2 * i] else {
                continue;
            }; // U 删掉的文件不提供名字
            let Some((head_defs, _)) = collect(lang, head_src) else {
                too_big.push(p.clone());
                continue;
            };
            let t_defs = match &blobs[2 * i + 1] {
                Some(b) => match collect(lang, b) {
                    Some((d, _)) => d,
                    None => {
                        too_big.push(p.clone());
                        continue;
                    }
                },
                None => Defs::new(),
            };
            for (name, q) in head_defs {
                if !t_defs.contains_key(&name) {
                    provided.entry(name).or_insert((p.clone(), q));
                }
            }
        }
    }

    // 2. R_S
    let s_files: Vec<String> = input
        .files
        .iter()
        .filter(|p| lang_of(p).is_some())
        .cloned()
        .collect();
    let mut wanted: BTreeMap<String, (String, u32)> = BTreeMap::new(); // 名字 → (文件, 行)
    let mut own: BTreeSet<String> = BTreeSet::new(); // S 自己新定义的名字
    if !s_files.is_empty() && !provided.is_empty() {
        let refs: Vec<&str> = s_files.iter().map(String::as_str).collect();
        let in_t = blobs_in_tree(repo, input.target_tree, &refs)?;
        let in_base = blobs_in_tree(repo, input.baseline, &refs)?;
        let mut oids: Vec<Option<&str>> = Vec::new();
        for p in &s_files {
            oids.push(in_t.get(p).map(String::as_str));
            oids.push(in_base.get(p).map(String::as_str));
        }
        let blobs = read_blobs(repo, &oids)?;
        for (i, p) in s_files.iter().enumerate() {
            let Some(lang) = lang_of(p) else { continue };
            let Some(t_src) = &blobs[2 * i] else { continue };
            let Some((_, t_refs)) = collect(lang, t_src) else {
                too_big.push(p.clone());
                continue;
            };
            let base_refs = match &blobs[2 * i + 1] {
                Some(b) => match collect(lang, b) {
                    Some((_, r)) => r,
                    None => {
                        too_big.push(p.clone());
                        continue;
                    }
                },
                None => Refs::new(),
            };
            let base_own = blobs[2 * i + 1]
                .as_ref()
                .map(|b| own_defs(lang, b))
                .unwrap_or_default();
            own.extend(own_defs(lang, t_src).difference(&base_own).cloned());
            for (name, line) in t_refs {
                if !base_refs.contains_key(&name) {
                    wanted.entry(name).or_insert((p.clone(), line));
                }
            }
        }
    }
    if !too_big.is_empty() {
        too_big.sort();
        too_big.dedup();
        report.unchecked.push(unchecked(
            format!(
                "文件超过 {} MiB，没有解析",
                crate::engine::svn_group_parse::MAX_PARSE_BYTES / 1024 / 1024
            ),
            too_big,
        ));
    }

    // 3. 候选
    let candidates: Vec<&str> = wanted
        .keys()
        .filter(|n| provided.contains_key(*n))
        .map(String::as_str)
        .collect();
    if candidates.is_empty() {
        return Ok(report);
    }

    // 4. 置信度
    let counted = grep_counts(repo, input.target_tree, &candidates, &[], budget).and_then(|t| {
        let base = grep_counts(repo, input.baseline, &candidates, &s_files, budget)?;
        Ok((t, base))
    });
    let (in_t, in_base) = match counted {
        Ok(v) => v,
        Err(e) => {
            report.unchecked.push(unchecked(
                format!(
                    "数同名出现次数时 git grep 失败了（{}），名字依赖没查",
                    e.message
                ),
                Vec::new(),
            ));
            return Ok(report);
        }
    };
    let grep_paths: Vec<String> = in_t
        .keys()
        .map(|(p, _)| p.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let inside = match (input.inside)(&grep_paths) {
        Ok(v) => v,
        Err(e) => {
            report.unchecked.push(unchecked(
                format!("核对白名单失败了（{}），名字依赖没查", e.message),
                Vec::new(),
            ));
            return Ok(report);
        }
    };
    let s_set: BTreeSet<&str> = s_files.iter().map(String::as_str).collect();
    for name in candidates {
        let mut total: u32 = 0;
        let mut s_new: u32 = 0;
        for ((p, n), c) in &in_t {
            if n != name || !inside.contains(p) || lang_of(p).is_none() {
                continue;
            }
            total += c;
            if s_set.contains(p.as_str()) {
                let before = in_base
                    .get(&(p.clone(), name.to_string()))
                    .copied()
                    .unwrap_or(0);
                s_new += c.saturating_sub(before);
            }
        }
        let (used_in, used_line) = wanted[name].clone();
        let (defined_in, qualified) = provided[name].clone();
        let mut dep = NameDependency {
            name: name.to_string(),
            qualified,
            used_in,
            used_line,
            defined_in,
            defined_by: None,
            elsewhere: total.saturating_sub(s_new) + u32::from(own.contains(name)),
        };
        if dep.elsewhere == 0 {
            dep.defined_by = defined_by(repo, input, &dep.name, &dep.defined_in);
            report.warnings.push(dep);
        } else {
            report.hints.push(dep);
        }
    }
    let order = |a: &NameDependency, b: &NameDependency| {
        (&a.used_in, a.used_line, &a.name).cmp(&(&b.used_in, b.used_line, &b.name))
    };
    report.warnings.sort_by(order);
    report.hints.sort_by(order);
    Ok(report)
}

/// 加了这个名字的那个提交：`git log -S<名字> 基线..HEAD -- <定义文件>`，不在 S 里的。`-S` 认的是出现次数，
/// 后来只多调用一次的提交也在里面，所以有好几个时取最新的、真正加了**定义**的那个；都认不出时取最新的。
/// 查不到或 git 失败都给 None（前端只写文件）。
fn defined_by(repo: &str, input: &NamesInput, name: &str, path: &str) -> Option<CommitRef> {
    let range = format!("{}..{}", input.baseline, input.head);
    let pick = format!("-S{name}");
    let spec = format!(":(literal){path}");
    let (code, out) = run_git_code(
        repo,
        &["log", "--format=%H%x00%s", &pick, &range, "--", &spec],
    )
    .ok()?;
    if code != 0 {
        return None;
    }
    let found: Vec<(&str, &str)> = out
        .lines()
        .filter_map(|l| l.split_once('\0'))
        .filter(|(oid, _)| !input.selected.iter().any(|s| s == oid))
        .collect();
    let (oid, summary) = match found.as_slice() {
        // 多数情况只有一个：不用再读内容
        [only] => *only,
        many => *many
            .iter()
            .find(|(oid, _)| adds_definition(repo, oid, name, path).unwrap_or(false))
            .or(many.first())?,
    };
    Some(CommitRef {
        oid: oid.to_string(),
        summary: summary.to_string(),
    })
}

/// `commit` 是不是在 `path` 里加了 `name` 的定义：这个提交里有、它的第一父提交里没有。
fn adds_definition(repo: &str, commit: &str, name: &str, path: &str) -> Result<bool> {
    let Some(lang) = lang_of(path) else {
        return Ok(false);
    };
    let parent = format!("{commit}^");
    let now = blobs_in_tree(repo, commit, &[path])?;
    let before = blobs_in_tree(repo, &parent, &[path])?;
    let blobs = read_blobs(
        repo,
        &[
            now.get(path).map(String::as_str),
            before.get(path).map(String::as_str),
        ],
    )?;
    let defines = |b: &Option<Vec<u8>>| {
        b.as_ref()
            .and_then(|b| collect(lang, b))
            .is_some_and(|(defs, _)| defs.contains_key(name))
    };
    Ok(defines(&blobs[0]) && !defines(&blobs[1]))
}
