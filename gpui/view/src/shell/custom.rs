//! 自定义命令的占位符。移植自 `src/engine/customCommands.ts`
//! （测试对应 `tests/vitest/customCommands.test.ts`）。

use jkk_core::engine::custom_config::CustomCommand;

/// 占位符的取值来源：当前打开的仓库。
pub struct Context<'a> {
    pub worktree: &'a str,
    pub branch: &'a str,
    pub head: &'a str,
}

/// 展开后可以直接启动的一次调用。
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

/// 整段只扫一遍：替换进去的值里碰巧有占位符也不再展开。不认识的名字原样留着。
pub fn expand(text: &str, ctx: &Context) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('$') {
        let (before, from) = rest.split_at(at);
        out.push_str(before);
        let name_len = from
            .char_indices()
            .skip(1)
            .find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_'))
            .map_or(from.len(), |(i, _)| i);
        // 整个名字都对上才算：`$HEADER` 不是 `$HEAD` 加 ER
        let (name, after) = from.split_at(name_len);
        out.push_str(match name {
            "$WORKTREE" => ctx.worktree,
            "$BRANCH" => ctx.branch,
            "$HEAD" => ctx.head,
            other => other,
        });
        rest = after;
    }
    out + rest
}

pub fn plan(command: &CustomCommand, ctx: &Context) -> Plan {
    let cwd = expand(&command.cwd, ctx);
    Plan {
        program: expand(&command.program, ctx),
        args: command.args.iter().map(|a| expand(a, ctx)).collect(),
        // 空串会被当成一个真的目录去切换，必然失败
        cwd: (!cwd.is_empty()).then_some(cwd),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: Context = Context {
        worktree: "D:\\repo\\$1 $& $BRANCH",
        branch: "feat/x",
        head: "abc123",
    };

    #[test]
    fn each_name_is_replaced_once_and_literally() {
        assert_eq!(expand("$WORKTREE", &CTX), CTX.worktree);
        assert_eq!(expand("a/$BRANCH/b $HEAD", &CTX), "a/feat/x/b abc123");
        assert_eq!(
            expand("--dir=$WORKTREE!", &CTX),
            format!("--dir={}!", CTX.worktree)
        );
    }

    #[test]
    fn unknown_names_stay() {
        for text in ["$HEADER", "$NOPE x", "$", "a$", "价$格", "没有"] {
            assert_eq!(expand(text, &CTX), text);
        }
    }

    #[test]
    fn every_part_is_expanded_and_an_empty_folder_is_left_out() {
        let command = |cwd: &str| CustomCommand {
            id: "x".into(),
            label: "x".into(),
            program: "$HEAD.exe".into(),
            args: vec!["$BRANCH".into()],
            cwd: cwd.into(),
        };
        let p = plan(&command("$BRANCH"), &CTX);
        assert_eq!(p.program, "abc123.exe");
        assert_eq!(p.args, ["feat/x"]);
        assert_eq!(p.cwd.as_deref(), Some("feat/x"));
        assert_eq!(plan(&command(""), &CTX).cwd, None);
    }
}
