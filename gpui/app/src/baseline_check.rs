//! 手动体检基线，和「git 说改了、SVN 说没改」的查找。
//!
//! 体检要联网核对，慢的时候几十秒：框一点就开，可以放到后台，核对照样继续。

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::WindowExt as _;
use gpui_kit::*;
use jkk_core::engine::svn_health::Health;
use jkk_core::engine::svn_init::check_current_baseline;
use jkk_core::engine::svn_lock;
use jkk_core::engine::svn_mismatch::{find_baseline_mismatch, BaselineMismatch};
use jkk_core::engine::svn_sync::check_sync;
use jkk_view::svn::baseline::{check_blocked, cleared, mismatch_applies, not_the_baseline};
use jkk_view::svn::health::{describe_health, Tone};
use jkk_view::svn::{Action, Sync};

use crate::svn_state::{inputs, read_sync, Inputs};
use crate::{theme, JkkWindow, Notice};

/// 改动停下来这么久再查：查一次要起一个 `svn status`，连着存盘时不该一次次地跑。
const SETTLED: Duration = Duration::from_millis(1500);

const ROW: f32 = 22.;

enum Phase {
    Running(Instant),
    Done(Health),
    Failed(String),
}

/// 这次体检。
pub struct Check {
    phase: Phase,
    /// 点的时候横幅上列着的文件
    asked: Vec<String>,
    /// 查的是哪一条基线。基线换了，结论就过时了
    base: Option<String>,
    /// 开着的框。没开着时顶部留一行
    dialog: Option<EntityId>,
    _task: Task<()>,
}

impl Check {
    fn running(&self) -> bool {
        matches!(self.phase, Phase::Running(_))
    }

    /// 一行说清结果。
    fn title(&self) -> String {
        match &self.phase {
            Phase::Running(_) => "正在体检基线".to_string(),
            Phase::Done(health) => describe_health(health).title,
            Phase::Failed(_) => "没能完成体检".to_string(),
        }
    }
}

/// 在后台线程调用。
fn run(repo: &str) -> (Result<Health, String>, Option<String>) {
    let before = inputs(repo);
    let base = before.as_ref().and_then(|i| i.base.clone());
    (judge(repo, before.as_ref()), base)
}

fn judge(repo: &str, before: Option<&Inputs>) -> Result<Health, String> {
    // 登记着读：这时开始的 SVN 操作会等它，不会撞上它读 wc.db 而断在半路
    let _read = svn_lock::background_read(repo).map_err(|e| e.message)?;
    let health = check_current_baseline(repo).map_err(|e| e.message)?;
    if !matches!(health, Health::Lying { .. }) {
        return Ok(health);
    }
    // 点之前刚在别处更新过的，界面上可能还不知道：现场再核对一次
    let status = check_sync(repo).map_err(|e| e.message)?;
    if let Some(why) = not_the_baseline(&status.verdict) {
        return Err(why.into());
    }
    // 途中更新或跟进过：拿新文件比旧基线，对不上是必然的
    if read_sync(repo) != Sync::Idle || inputs(repo).as_ref() != before {
        return Err(
            "体检途中工作副本或基线有了变化，这次的结论不作数。等它停下来再体检一次。".into(),
        );
    }
    Ok(health)
}

impl JkkWindow {
    /// 开始体检。已经有一次在跑，就把它的框打开。
    pub fn start_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        let running = self.svn_state.check.as_ref().is_some_and(Check::running);
        if running {
            return self.show_check(window, cx);
        }
        let why = check_blocked(&self.svn_state.facts).map(str::to_string);
        if let Some(why) = why.or_else(|| self.must_wait("体检", cx)) {
            self.notice = Some(Notice::passing(why));
            cx.notify();
            return;
        }
        if !self.may_ask("体检基线", window, cx) {
            return;
        }
        let opened = self.opened;
        let work = cx.background_executor().spawn(async move { run(&repo) });
        let task = cx.spawn(async move |this, cx| {
            let (result, base) = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened {
                    this.checked_baseline(result, base, cx);
                }
            });
        });
        let mismatch = self.svn_state.facts.mismatch.as_ref();
        self.svn_state.check = Some(Check {
            phase: Phase::Running(Instant::now()),
            asked: mismatch.map(|m| m.files.clone()).unwrap_or_default(),
            base: None,
            dialog: None,
            _task: task,
        });
        self.show_check(window, cx);
    }

    fn checked_baseline(
        &mut self,
        result: Result<Health, String>,
        base: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
        let state = &mut self.svn_state;
        let Some(check) = &mut state.check else {
            return;
        };
        check.base = base;
        let good = match &result {
            Ok(health) => {
                if cleared(health, &check.asked) {
                    // 换行符、关键字这类差异体检看不出来，不记下的话横幅永远不走
                    state.cleared = Some((check.base.clone(), check.asked.clone()));
                    let asked = &check.asked;
                    state.facts.mismatch.take_if(|m| m.files == *asked);
                }
                describe_health(health).tone == Tone::Good
            }
            Err(_) => false,
        };
        check.phase = match result {
            Ok(health) => Phase::Done(health),
            Err(why) => Phase::Failed(why),
        };
        if !good {
            let title = check.title();
            self.say_if_unseen(&title, cx);
        }
    }

    fn show_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let owner = cx.entity();
        let view = cx.new(|cx| CheckDialog::new(&owner, cx));
        let Some(check) = &mut self.svn_state.check else {
            return;
        };
        check.dialog = Some(view.entity_id());
        cx.notify();
        window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .width(px(680.))
                .title("体检基线")
                .overlay_closable(false)
                .child(view.clone())
        });
    }

    /// 框关掉了。还在跑就是放到后台；看过结论的不再留着。
    fn check_closed(&mut self, dialog: EntityId, cx: &mut Context<Self>) {
        let state = &mut self.svn_state;
        let Some(check) = state.check.as_mut().filter(|c| c.dialog == Some(dialog)) else {
            return;
        };
        check.dialog = None;
        if !check.running() {
            state.check = None;
        }
        cx.notify();
    }

    /// 核对过一次状态：基线已经换了一条的话，原来的结论不留着。
    pub fn drop_outdated_check(&mut self) {
        let Some(base) = self.svn_state.base() else {
            return;
        };
        let check = self.svn_state.check.as_ref();
        if check.is_some_and(|c| !c.running() && c.base.as_ref() != Some(base)) {
            self.drop_old_check();
        }
    }

    /// 放到后台、已经有结论的，不要了。
    pub fn drop_old_check(&mut self) {
        self.svn_state
            .check
            .take_if(|c| c.dialog.is_none() && !c.running());
    }

    /// 放到后台的，在顶部留一行：标题、要不要留意、还在不在跑。
    pub fn check_row(&self) -> Option<(String, bool, bool)> {
        let check = self.svn_state.check.as_ref();
        let check = check.filter(|c| c.dialog.is_none())?;
        let good = match &check.phase {
            Phase::Running(_) => true,
            Phase::Done(health) => describe_health(health).tone == Tone::Good,
            Phase::Failed(_) => false,
        };
        Some((check.title(), !good, check.running()))
    }

    pub fn reopen_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_check(window, cx);
    }

    /// 仓库有过变化：等它停下来，查一次「git 说改了、SVN 说没改」的文件。
    pub fn look_for_mismatch(&mut self, cx: &mut Context<Self>) {
        if !mismatch_applies(&self.svn_state.facts) {
            self.svn_state.comparing = None;
            self.svn_state.facts.mismatch = None;
            return;
        }
        // 换掉上一次的就是重新计时
        self.svn_state.comparing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLED).await;
            let _ = this.update(cx, |this, cx| this.find_mismatch(cx));
        }));
    }

    /// 同时只查一次：已经开始的停不下来，一次次叠起来会互相拖慢。
    fn find_mismatch(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_path() else { return };
        if self.svn_state.finding {
            self.svn_state.find_again = true;
            return;
        }
        self.svn_state.finding = true;
        let opened = self.opened;
        let work = cx.background_executor().spawn(async move {
            // 登记着读：这时开始的同步会等它读完
            let _read = svn_lock::background_read(&repo)?;
            find_baseline_mismatch(&repo)
        });
        cx.spawn(async move |this, cx| {
            // 查不成就当没有：这只是提醒，手动体检还在
            let found = work.await.ok();
            let _ = this.update(cx, |this, cx| {
                if this.opened == opened {
                    this.found_mismatch(found, cx);
                }
            });
        })
        .detach();
    }

    fn found_mismatch(&mut self, found: Option<BaselineMismatch>, cx: &mut Context<Self>) {
        // 途中开始了别的操作，看到的是半成品；做完会再来一次
        let steady = mismatch_applies(&self.svn_state.facts) && self.doing().is_none();
        let state = &mut self.svn_state;
        state.finding = false;
        // 只认同一条基线上查过的：基线换了，内容可能又不对了
        let base = state.base().cloned();
        let passed = |m: &BaselineMismatch| {
            let cleared = state.cleared.as_ref();
            cleared.is_some_and(|(of, files)| *of == base && *files == m.files)
        };
        let found = found.filter(|m| steady && !m.files.is_empty() && !passed(m));
        state.facts.mismatch = found;
        if std::mem::take(&mut state.find_again) {
            self.look_for_mismatch(cx);
        }
        cx.notify();
    }
}

struct CheckDialog {
    owner: WeakEntity<JkkWindow>,
    _tick: Task<()>,
}

impl CheckDialog {
    fn new(owner: &Entity<JkkWindow>, cx: &mut Context<Self>) -> Self {
        cx.observe(owner, |_, _, cx| cx.notify()).detach();
        let id = cx.entity_id();
        // 点按钮、按 Esc、点右上角的叉，都走这里
        cx.on_release(move |this, cx| {
            let _ = this
                .owner
                .update(cx, |owner, cx| owner.check_closed(id, cx));
        })
        .detach();
        let tick = cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
        });
        CheckDialog {
            owner: owner.downgrade(),
            _tick: tick,
        }
    }

    fn files(&self, range: Range<usize>, cx: &App) -> Vec<Div> {
        let Some(owner) = self.owner.upgrade() else {
            return Vec::new();
        };
        let check = owner.read(cx).svn_state.check.as_ref();
        let Some(Phase::Done(Health::Lying { files })) = check.map(|c| &c.phase) else {
            return Vec::new();
        };
        let files = files.get(range).unwrap_or_default().iter();
        let row = |f: &String| div().h(px(ROW)).truncate().child(f.clone());
        files.map(row).collect()
    }
}

impl Render for CheckDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = |label: &'static str| {
            Button::new("check-close")
                .label(label)
                .on_click(|_, window, cx| window.close_dialog(cx))
        };
        let page = div().flex().flex_col().gap(px(10.));
        let buttons = div().flex().justify_end().gap(px(8.));
        let owner = self.owner.upgrade();
        let state = owner.as_ref().map(|o| &o.read(cx).svn_state);
        let Some(check) = state.and_then(|s| s.check.as_ref()) else {
            return page.child(buttons.child(close("知道了")));
        };
        let heading = |color: u32, title: String| {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(color))
                .child(title)
        };
        match &check.phase {
            Phase::Running(since) => page
                .child(heading(
                    theme::FG,
                    "正在联系 SVN 服务器，逐个文件核对…".into(),
                ))
                .child("文件多、网络慢时要几十秒。可以放到后台，接着做别的，结果会留在顶部。这期间开始的 SVN 操作会先等它一会儿。")
                .child(
                    div()
                        .text_color(rgb(theme::MID))
                        .child(format!("已用 {} 秒", since.elapsed().as_secs())),
                )
                .child(buttons.child(close("放到后台").primary())),
            Phase::Failed(why) => page
                .child(heading(theme::WARN, check.title()))
                .child("这次没核对成，不代表基线有问题。")
                .child(div().text_color(rgb(theme::MID)).child(why.clone()))
                .child(buttons.child(close("知道了").primary())),
            Phase::Done(Health::Lying { files }) => {
                let room = (f32::from(window.viewport_size().height) - 360.).clamp(80., 420.);
                #[allow(clippy::cast_precision_loss)] // 只用来算高度
                let tall = room.min(files.len() as f32 * ROW);
                let list = uniform_list(
                    "check-files",
                    files.len(),
                    cx.processor(|this, range, _, cx| this.files(range, cx)),
                );
                let all = files.join("\n");
                page.child(heading(theme::ERROR, check.title()))
                    .child("这些文件，基线记的内容和服务器上的不一样。重建基线就能改对，工作目录里的文件不会动。")
                    .child(
                        div()
                            .h(px(tall))
                            .font_family(theme::MONO_FONT)
                            .child(list.size_full()),
                    )
                    .child(
                        buttons
                            .child(Button::new("check-copy").label("复制").on_click(
                                move |_, _, cx| crate::copied::copy("文件清单", all.clone(), cx),
                            ))
                            .child(close("先不管"))
                            .child(
                                Button::new("check-rebuild")
                                    .label("重建基线…")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        window.close_dialog(cx);
                                        let _ = this.owner.update(cx, |owner, cx| {
                                            owner.on_svn(Action::Rebuild, window, cx);
                                        });
                                    })),
                            ),
                    )
            }
            Phase::Done(health) => {
                let note = describe_health(health);
                let color = match note.tone {
                    Tone::Good => theme::ADDED,
                    Tone::Warn => theme::WARN,
                    Tone::Bad => theme::ERROR,
                };
                page.child(heading(color, note.title))
                    .children(note.detail.lines().map(|l| div().child(l.to_string())))
                    .child(buttons.child(close("知道了").primary()))
            }
        }
    }
}
