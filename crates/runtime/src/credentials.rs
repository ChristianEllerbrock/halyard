//! Credentials for test environments that no AI gets to see. The user enters them in Halyard,
//! which keeps the values in memory only; the names are saved. A worker runs the command that
//! needs them through `halyard with <set> -- <command>`: that process gets the values from
//! Halyard, hands them to the command as environment variables and masks them in its output.
//!
//! This guards against credentials ending up in chats, databases and session files by
//! accident. It cannot stop a program that gets them from passing them on.

use crate::Runtime;
use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use orch_core::bus::BusEvent;
use orch_core::model::{
    Project, ProjectId, Scope, Task, TaskId, TaskState, Workspace, WorkspaceId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::net::SocketAddr;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use zeroize::{Zeroize, Zeroizing};

/// The Halyard program, for workers to call.
pub const BIN_ENV: &str = "HALYARD";
const ADDR_ENV: &str = "HALYARD_CREDENTIALS_ADDR";
const TOKEN_ENV: &str = "HALYARD_CREDENTIALS_TOKEN";

/// Shorter values are not masked: they would match all over ordinary output.
pub const MIN_MASKED: usize = 4;
pub const MASK: &str = "\u{2022}\u{2022}\u{2022}";
/// How long one `halyard with` waits for the user. Below the time limit AIs set for commands.
const WAIT_FOR_USER: Duration = Duration::from_secs(90);
/// Exit code of `halyard with` when the user has not entered the values yet (EX_TEMPFAIL).
const NOT_YET: u8 = 75;

/// A credential set as the user interface and the AIs see it: without values.
#[derive(Debug, Clone, PartialEq)]
pub struct CredentialSet {
    pub name: String,
    pub fields: Vec<CredentialField>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CredentialField {
    /// The environment variable.
    pub name: String,
    /// Masked in output.
    pub hidden: bool,
    /// Whether Halyard has its value right now.
    pub entered: bool,
}

impl CredentialSet {
    pub fn entered(&self) -> bool {
        self.fields.iter().all(|f| f.entered)
    }
}

/// A field to save. No `Debug`: it holds a value.
pub struct FieldInput {
    pub name: String,
    pub hidden: bool,
    /// `None` keeps the value the field has.
    pub value: Option<Zeroizing<String>>,
}

/// What is saved of a set.
#[derive(Clone, Serialize, Deserialize)]
struct SavedSet {
    name: String,
    fields: Vec<SavedField>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SavedField {
    name: String,
    hidden: bool,
}

enum Place {
    /// The set at this index has the same variables.
    Same(usize),
    /// Add it under this name.
    New(String),
}

/// Where a repository's `set` goes among `sets`: under its own name, else one with the
/// repository's name in it, numbered if that is taken too.
fn place_for(sets: &[SavedSet], set: &SavedSet, repo: &str) -> Place {
    let slug: String = repo
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '-'
            }
        })
        .take(20)
        .collect();
    let vars =
        |s: &SavedSet| -> BTreeSet<String> { s.fields.iter().map(|f| f.name.clone()).collect() };
    let mut name = set.name.clone();
    let mut n = 1;
    loop {
        match sets.iter().position(|s| s.name == name) {
            None => return Place::New(name),
            Some(at) if vars(&sets[at]) == vars(set) => return Place::Same(at),
            Some(_) => {}
        }
        let tail = match n {
            1 => format!("-{slug}"),
            _ => format!("-{slug}-{n}"),
        };
        let head: String = set.name.chars().take(MAX_SET_NAME - tail.len()).collect();
        name = head + &tail;
        n += 1;
    }
}

type FieldKey = (Scope, String, String);

/// The values and who waits for them. Never saved, never printed.
#[derive(Default)]
pub(crate) struct Credentials {
    values: Mutex<HashMap<FieldKey, Zeroizing<String>>>,
    /// The tasks running now, by the token their agents got.
    tokens: Mutex<HashMap<String, TaskId>>,
    /// The set a task asked for and did not get yet, and where it belongs.
    requests: Mutex<HashMap<TaskId, (Scope, String)>>,
    changed: tokio::sync::Notify,
    addr: OnceLock<SocketAddr>,
}

impl Credentials {
    pub(crate) fn any(&self) -> bool {
        !self.values.lock().expect("values lock").is_empty()
    }
}

#[derive(Serialize, Deserialize)]
struct Request {
    token: String,
    set: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Reply {
    Fields(Vec<ReplyField>),
    /// The user was asked and has not answered yet.
    Waiting,
    Refused(String),
}

#[derive(Serialize, Deserialize)]
struct ReplyField {
    name: String,
    value: String,
    hidden: bool,
}

impl Drop for ReplyField {
    fn drop(&mut self) {
        self.value.zeroize();
    }
}

/// Settings key of a project's or workspace's sets, see `Scope::key`.
pub(crate) const SETS: &str = "credentials";

const MAX_SET_NAME: usize = 40;

/// A set name goes on a command line, so it needs no quoting.
fn check_set_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("Give the set a name, e.g. staging.");
    }
    let ok = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
    if !name.chars().all(ok) || name.starts_with('-') || name.len() > MAX_SET_NAME {
        bail!("The name may have letters, digits, \"-\", \"_\" and \".\", 40 at most.");
    }
    Ok(())
}

fn check_field_name(name: &str) -> Result<()> {
    let ok = name
        .chars()
        .enumerate()
        .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()));
    if name.is_empty() || !ok {
        bail!("\"{name}\" is no variable name: use letters, digits and \"_\", e.g. STAGING_USER.");
    }
    // These change how programs start instead of telling them something.
    let upper = name.to_ascii_uppercase();
    if [
        "PATH",
        "HOME",
        "SHELL",
        "IFS",
        "ENV",
        "BASH_ENV",
        "NODE_OPTIONS",
    ]
    .contains(&&*upper)
        || ["LD_", "DYLD_", "HALYARD"]
            .iter()
            .any(|p| upper.starts_with(p))
    {
        bail!("The variable {name} is used by the system. Choose another name.");
    }
    Ok(())
}

impl Runtime {
    /// Hand credentials to the workers of this process. Without it (`halyard run`), nobody
    /// could enter any, and workers are not told about them.
    pub async fn serve_credentials(self: &Arc<Self>) -> Result<()> {
        // Loopback, and every request needs the token of a running task.
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let _ = self.credentials.addr.set(listener.local_addr()?);
        let rt = Arc::downgrade(self);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Some(rt) = rt.upgrade() else { break };
                tokio::spawn(async move {
                    if let Err(e) = rt.answer(stream).await {
                        tracing::debug!("a credentials request ended early: {e:#}");
                    }
                });
            }
        });
        Ok(())
    }

    async fn answer(&self, mut stream: TcpStream) -> Result<()> {
        let mut line = String::new();
        let mut reader = BufReader::new((&mut stream).take(4096));
        tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line)).await??;
        let req: Request = serde_json::from_str(&line)?;
        let reply = self.wait_for_set(&req).await;
        let json = Zeroizing::new(serde_json::to_vec(&reply)?);
        stream.write_all(&json).await?;
        stream.shutdown().await?;
        Ok(())
    }

    async fn wait_for_set(&self, req: &Request) -> Reply {
        let task = {
            let tokens = self.credentials.tokens.lock().expect("tokens lock");
            tokens.get(&req.token).copied()
        };
        let Some(task) = task.and_then(|id| self.task(id).ok()) else {
            return Reply::Refused("this task is not running any more".into());
        };
        let deadline = tokio::time::Instant::now() + WAIT_FOR_USER;
        loop {
            let changed = self.credentials.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let scope = self.settings_scope(&task);
            let sets = self.credential_sets(scope);
            let Some(set) = sets.iter().find(|s| s.name == req.set) else {
                self.drop_request(task.id, &req.set);
                let names: Vec<_> = sets.iter().map(|s| s.name.as_str()).collect();
                return Reply::Refused(format!(
                    "there is no credential set \"{}\" (there is: {})",
                    req.set,
                    if names.is_empty() {
                        "none".to_string()
                    } else {
                        names.join(", ")
                    }
                ));
            };
            if set.entered() {
                self.drop_request(task.id, &req.set);
                return Reply::Fields(self.reply_fields(scope, set));
            }
            self.set_request(task.id, Some((scope, req.set.clone())));
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return Reply::Waiting;
            }
            let running = self
                .task(task.id)
                .is_ok_and(|t| t.state == TaskState::Running);
            if !running {
                return Reply::Refused("the task was stopped".into());
            }
        }
    }

    fn reply_fields(&self, scope: Scope, set: &CredentialSet) -> Vec<ReplyField> {
        let values = self.credentials.values.lock().expect("values lock");
        set.fields
            .iter()
            .filter_map(|f| {
                let value = values.get(&(scope, set.name.clone(), f.name.clone()))?;
                Some(ReplyField {
                    name: f.name.clone(),
                    value: value.as_str().to_owned(),
                    hidden: f.hidden,
                })
            })
            .collect()
    }

    /// What a worker of `task` needs to ask for credentials.
    pub(crate) fn credentials_env(&self, task: TaskId) -> Vec<(String, String)> {
        let Some(addr) = self.credentials.addr.get() else {
            return Vec::new();
        };
        let Ok(exe) = orch_agents::mcp_link::current_exe() else {
            return Vec::new();
        };
        let token = uuid::Uuid::new_v4().simple().to_string();
        let mut tokens = self.credentials.tokens.lock().expect("tokens lock");
        tokens.insert(token.clone(), task);
        vec![
            (BIN_ENV.into(), exe.to_string_lossy().into_owned()),
            (ADDR_ENV.into(), addr.to_string()),
            (TOKEN_ENV.into(), token),
        ]
    }

    /// The task's agent ended: its token is worth nothing from now on.
    pub(crate) fn revoke_credentials(&self, task: TaskId) {
        let mut tokens = self.credentials.tokens.lock().expect("tokens lock");
        tokens.retain(|_, t| *t != task);
        drop(tokens);
        self.credentials.changed.notify_waiters();
    }

    /// Tells a worker which credential sets there are and how to use them.
    pub(crate) fn credentials_note(&self, task: &Task) -> Option<String> {
        self.credentials.addr.get()?;
        // Those of the project the task's settings come from.
        let sets = self.credential_sets(self.settings_scope(task));
        if sets.is_empty() {
            return None;
        }
        let list: Vec<String> = sets
            .iter()
            .map(|s| {
                let fields: Vec<_> = s.fields.iter().map(|f| f.name.as_str()).collect();
                format!("- {}: {}", s.name, fields.join(", "))
            })
            .collect();
        Some(format!(
            "Credentials: you can use credential sets to log in to test environments. You \
             get their names, never their values:\n\n{}\n\nWhen your task needs one, run the \
             command that logs in through Halyard: \"${BIN_ENV}\" with <set> -- <command>. Only \
             that command gets the fields, as environment variables; to use one in a shell, \
             write \"${BIN_ENV}\" with <set> -- sh -c '...' in single quotes. Hidden values show \
             as {MASK} in its output.\n\
             Rules: never try to find out a value, never print, encode or write one to a file, \
             and never ask the user for one. Have the code read the environment variables. Keep \
             no login state, traces, videos or screenshots of a login; delete them when a tool \
             makes them. Exit code {NOT_YET} means the user has not entered the values yet: they \
             were asked, so run the same command again. After five tries, go on without it and \
             say in your result what you could not check.",
            list.join("\n")
        ))
    }

    fn saved_sets(&self, scope: Scope) -> Vec<SavedSet> {
        self.setting(&scope.key(SETS))
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// The saved sets of a new workspace: its own, plus those of its repositories. Sets with
    /// the same name and variables become one; one whose name is taken by other variables gets
    /// the repository's name added. Values are not copied. `None`: there are none.
    pub(crate) fn sets_taken_over(
        &self,
        w: &Workspace,
        sources: &[(Project, Scope)],
    ) -> Result<Option<String>> {
        let variables = |s: &SavedSet| -> BTreeSet<String> {
            s.fields.iter().map(|f| f.name.clone()).collect()
        };
        let mut sets = self.saved_sets(w.id.into());
        let own = sets.len();
        // Where each set went: the name it had in its repository, and its place in `sets`.
        let mut placed: Vec<(String, usize)> =
            sets.iter().map(|s| s.name.clone()).zip(0..).collect();
        for (project, scope) in sources {
            let repo = &project.name;
            for set in self.saved_sets(*scope) {
                let vars = variables(&set);
                let same = placed
                    .iter()
                    .find(|(name, at)| *name == set.name && variables(&sets[*at]) == vars)
                    .map(|(_, at)| *at);
                let name = set.name.clone();
                let at = match same {
                    Some(at) => at,
                    None => match place_for(&sets, &set, repo) {
                        Place::Same(at) => at,
                        Place::New(free) => {
                            sets.push(SavedSet {
                                name: free,
                                fields: set.fields.clone(),
                            });
                            sets.len() - 1
                        }
                    },
                };
                // A value one repository hides stays hidden; the workspace's own set stays.
                if at >= own {
                    for field in &mut sets[at].fields {
                        field.hidden |= set.fields.iter().any(|f| f.name == field.name && f.hidden);
                    }
                }
                placed.push((name, at));
            }
        }
        sets.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(if sets.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&sets)?)
        })
    }

    /// The saved sets of a repository when the workspaces that held it alone are deleted:
    /// its own and theirs, so that their values are still masked. `None`: they had none.
    pub(crate) fn sets_left_to(
        &self,
        project: ProjectId,
        from: &[WorkspaceId],
    ) -> Result<Option<String>> {
        let theirs: Vec<SavedSet> = from
            .iter()
            .flat_map(|w| self.saved_sets((*w).into()))
            .collect();
        if theirs.is_empty() {
            return Ok(None);
        }
        let mut sets = self.saved_sets(project.into());
        for set in theirs {
            let Some(own) = sets.iter_mut().find(|s| s.name == set.name) else {
                sets.push(set);
                continue;
            };
            for field in set.fields {
                match own.fields.iter_mut().find(|f| f.name == field.name) {
                    Some(f) => f.hidden |= field.hidden,
                    None => own.fields.push(field),
                }
            }
        }
        sets.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(serde_json::to_string(&sets)?))
    }

    fn workspaces_with(&self, project: ProjectId) -> Vec<WorkspaceId> {
        self.workspaces()
            .into_iter()
            .filter(|w| w.projects.contains(&project))
            .map(|w| w.id)
            .collect()
    }

    /// The credential sets of a project or workspace itself, by name.
    pub fn credential_sets(&self, scope: impl Into<Scope>) -> Vec<CredentialSet> {
        let scope = scope.into();
        let saved = self.saved_sets(scope);
        let values = self.credentials.values.lock().expect("values lock");
        saved
            .into_iter()
            .map(|s| CredentialSet {
                fields: s
                    .fields
                    .into_iter()
                    .map(|f| CredentialField {
                        entered: values.contains_key(&(scope, s.name.clone(), f.name.clone())),
                        name: f.name,
                        hidden: f.hidden,
                    })
                    .collect(),
                name: s.name,
            })
            .collect()
    }

    /// Create a set, or change the one named `old`. The names are saved, the values kept in
    /// memory until Halyard quits.
    pub fn save_credential_set(
        &self,
        scope: impl Into<Scope>,
        old: Option<&str>,
        name: &str,
        fields: Vec<FieldInput>,
    ) -> Result<()> {
        let scope = scope.into();
        check_set_name(name)?;
        if fields.is_empty() {
            bail!("Add at least one variable.");
        }
        let mut seen = BTreeSet::new();
        for f in &fields {
            check_field_name(&f.name)?;
            if !seen.insert(f.name.as_str()) {
                bail!("The variable {} is there twice.", f.name);
            }
        }
        let mut sets = self.saved_sets(scope);
        if old != Some(name) && sets.iter().any(|s| s.name == name) {
            bail!("There already is a set named {name}.");
        }
        let set = SavedSet {
            name: name.into(),
            fields: fields
                .iter()
                .map(|f| SavedField {
                    name: f.name.clone(),
                    hidden: f.hidden,
                })
                .collect(),
        };
        match sets.iter_mut().find(|s| Some(s.name.as_str()) == old) {
            Some(s) => *s = set,
            None => sets.push(set),
        }
        sets.sort_by(|a, b| a.name.cmp(&b.name));
        self.set_setting(&scope.key(SETS), Some(&serde_json::to_string(&sets)?))?;
        {
            let mut values = self.credentials.values.lock().expect("values lock");
            let before = old.unwrap_or(name).to_string();
            let mut next = Vec::new();
            for f in fields {
                let kept = values.remove(&(scope, before.clone(), f.name.clone()));
                if let Some(v) = f.value.filter(|v| !v.is_empty()).or(kept) {
                    next.push(((scope, name.to_string(), f.name), v));
                }
            }
            // Fields that are gone.
            values.retain(|(p, s, _), _| *p != scope || *s != before);
            values.extend(next);
        }
        self.credentials_changed();
        Ok(())
    }

    /// Drop a set's values; its names stay.
    pub fn forget_credentials(&self, scope: impl Into<Scope>, set: &str) {
        let scope = scope.into();
        self.drop_values(scope, Some(set));
        self.credentials_changed();
    }

    pub fn delete_credential_set(&self, scope: impl Into<Scope>, set: &str) -> Result<()> {
        let scope = scope.into();
        let mut sets = self.saved_sets(scope);
        sets.retain(|s| s.name != set);
        let json = if sets.is_empty() {
            None
        } else {
            Some(serde_json::to_string(&sets)?)
        };
        self.set_setting(&scope.key(SETS), json.as_deref())?;
        self.forget_credentials(scope, set);
        Ok(())
    }

    /// The project or workspace was removed.
    pub(crate) fn remove_credentials_of(&self, scope: Scope) {
        let _ = self.set_setting(&scope.key(SETS), None);
        self.drop_values(scope, None);
        self.credentials_changed();
    }

    /// The values entered for `from` are `to`'s now.
    pub(crate) fn move_values(&self, from: Scope, to: Scope) {
        let mut values = self.credentials.values.lock().expect("values lock");
        let keys: Vec<FieldKey> = values.keys().filter(|k| k.0 == from).cloned().collect();
        for key in keys {
            if let Some(v) = values.remove(&key) {
                values.insert((to, key.1, key.2), v);
            }
        }
    }

    pub(crate) fn drop_values(&self, scope: Scope, set: Option<&str>) {
        let mut values = self.credentials.values.lock().expect("values lock");
        values.retain(|(p, s, _), _| *p != scope || set.is_some_and(|set| s != set));
    }

    /// Values, sets or a workspace's projects changed: whoever waits looks again.
    pub(crate) fn credentials_changed(&self) {
        // Requests that are answered now, or whose set is gone.
        self.credentials
            .requests
            .lock()
            .expect("requests lock")
            .retain(|task, (scope, set)| {
                // Its repository may have joined or left a project.
                if let Ok(task) = self.task(*task) {
                    *scope = self.settings_scope(&task);
                }
                self.credential_sets(*scope)
                    .iter()
                    .any(|s| s.name == *set && !s.entered())
            });
        self.credentials.changed.notify_waiters();
        self.bus.publish(BusEvent::CredentialsChanged);
    }

    pub(crate) fn set_request(&self, task: TaskId, set: Option<(Scope, String)>) {
        let mut requests = self.credentials.requests.lock().expect("requests lock");
        let before = match set.clone() {
            Some(set) => requests.insert(task, set),
            None => requests.remove(&task),
        };
        drop(requests);
        if before != set {
            self.bus.publish(BusEvent::CredentialsChanged);
        }
    }

    /// The task does not wait for `set` any more.
    fn drop_request(&self, task: TaskId, set: &str) {
        if self.credential_request(task).is_some_and(|(_, s)| s == set) {
            self.set_request(task, None);
        }
    }

    /// The credential set the task asked for and that is not entered yet, and where it belongs.
    pub fn credential_request(&self, task: TaskId) -> Option<(Scope, String)> {
        let requests = self.credentials.requests.lock().expect("requests lock");
        requests.get(&task).cloned()
    }

    /// Masks the values Halyard has now for the task's project and all of its workspaces: also
    /// those the task itself can't use, as its agent reads the other repositories.
    pub(crate) fn masker(&self, task: &Task) -> Option<Masker> {
        if !self.credentials.any() {
            return None;
        }
        let mut scopes: BTreeSet<Scope> = self
            .workspaces_with(task.project_id)
            .into_iter()
            .chain(task.workspace_id)
            .map(Scope::from)
            .collect();
        scopes.insert(task.project_id.into());
        let mut patterns = Vec::new();
        for scope in scopes {
            for set in self.credential_sets(scope) {
                patterns.extend(patterns_of(&self.reply_fields(scope, &set)));
            }
        }
        Masker::new(patterns)
    }

    /// Files the task added or changed that contain a value of its credentials, and
    /// "its commits" when one of these has it (also if a later one removed it).
    pub(crate) fn files_with_credentials(&self, task: &Task) -> Vec<String> {
        let (Some(masker), Some(wt)) = (self.masker(task), &task.worktree) else {
            return Vec::new();
        };
        let Ok(repo) = orch_git::Repo::open(wt) else {
            return Vec::new();
        };
        let mut in_commits = false;
        let mut files: BTreeSet<String> = repo
            .uncommitted_files()
            .unwrap_or_default()
            .into_iter()
            .collect();
        if let (Ok(project), Some(branch)) = (self.project(task.project_id), &task.branch)
            && let Ok(main) = orch_git::Repo::open(&project.root)
        {
            files.extend(main.files_changed_by(branch).unwrap_or_default());
            in_commits = main
                .patches_of(branch)
                .is_ok_and(|p| masker.finds(p.as_bytes()));
        }
        files
            .into_iter()
            .filter(|f| std::fs::read(wt.join(f)).is_ok_and(|bytes| masker.finds(&bytes)))
            .chain(in_commits.then(|| "its commits".to_string()))
            .collect()
    }
}

/// The value as it may show up in output: as it is, in a URL, in JSON, in Base64, and with a
/// user name in an HTTP login.
fn patterns_of(fields: &[ReplyField]) -> Vec<Zeroizing<Vec<u8>>> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    let base64 = |s: &str, out: &mut Vec<Zeroizing<Vec<u8>>>| {
        // Without padding first, so that the padded form is covered as well.
        for e in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE_NO_PAD] {
            out.push(Zeroizing::new(e.encode(s).into_bytes()));
        }
    };
    let mut out = Vec::new();
    for f in fields
        .iter()
        .filter(|f| f.hidden && f.value.len() >= MIN_MASKED)
    {
        out.push(Zeroizing::new(f.value.clone().into_bytes()));
        base64(&f.value, &mut out);
        for (plus, lower) in [(false, false), (false, true), (true, false)] {
            out.push(Zeroizing::new(percent_encode(&f.value, plus, lower)));
        }
        if let Ok(json) = serde_json::to_string(&f.value) {
            let json = Zeroizing::new(json);
            out.push(Zeroizing::new(json.trim_matches('"').as_bytes().to_vec()));
        }
        for user in fields.iter().filter(|u| u.name != f.name) {
            let pair = Zeroizing::new(format!("{}:{}", user.value, f.value));
            base64(&pair, &mut out);
        }
    }
    out
}

fn percent_encode(s: &str, plus: bool, lower: bool) -> Vec<u8> {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' if plus => out.push('+'),
            _ if lower => out.push_str(&format!("%{b:02x}")),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out.into_bytes()
}

/// Replaces values in a stream of output, also when one is split between two reads.
#[derive(Clone)]
pub(crate) struct Masker {
    /// Longest first.
    patterns: Vec<Zeroizing<Vec<u8>>>,
    /// The end of the last chunk, when it may be the start of a value.
    held: Zeroizing<Vec<u8>>,
}

impl Masker {
    fn new(mut patterns: Vec<Zeroizing<Vec<u8>>>) -> Option<Self> {
        patterns.retain(|p| p.len() >= MIN_MASKED);
        patterns.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        patterns.dedup();
        (!patterns.is_empty()).then(|| Self {
            patterns,
            held: Zeroizing::new(Vec::new()),
        })
    }

    fn push(&mut self, chunk: &[u8]) -> Vec<u8> {
        let mut buf = std::mem::take(&mut *self.held);
        buf.extend_from_slice(chunk);
        let (out, used) = self.scan(&buf, false);
        *self.held = buf[used..].to_vec();
        buf.zeroize();
        out
    }

    fn finish(&mut self) -> Vec<u8> {
        let buf = Zeroizing::new(std::mem::take(&mut *self.held));
        self.scan(&buf, true).0
    }

    /// The masked text and how much of `buf` it covers.
    fn scan(&self, buf: &[u8], last: bool) -> (Vec<u8>, usize) {
        let mut out = Vec::with_capacity(buf.len());
        let mut i = 0;
        'next: while i < buf.len() {
            let rest = &buf[i..];
            // Longest first: a value that is the start of another one must not end it early.
            for p in self.patterns.iter().filter(|p| p[0] == rest[0]) {
                if rest.starts_with(p) {
                    out.extend_from_slice(MASK.as_bytes());
                    i += p.len();
                    continue 'next;
                }
                if !last && p.starts_with(rest) {
                    return (out, i);
                }
            }
            out.push(rest[0]);
            i += 1;
        }
        (out, i)
    }

    pub(crate) fn mask(&self, text: &str) -> String {
        String::from_utf8_lossy(&self.scan(text.as_bytes(), true).0).into_owned()
    }

    pub(crate) fn finds(&self, bytes: &[u8]) -> bool {
        self.patterns
            .iter()
            .any(|p| bytes.windows(p.len()).any(|w| w == p.as_slice()))
    }

    /// `v` with the values masked in all of its texts.
    pub(crate) fn mask_json<T: Serialize + serde::de::DeserializeOwned>(&self, v: T) -> T {
        fn walk(m: &Masker, v: &mut serde_json::Value) {
            match v {
                serde_json::Value::String(s) => *s = m.mask(s),
                serde_json::Value::Array(a) => a.iter_mut().for_each(|v| walk(m, v)),
                serde_json::Value::Object(o) => o.values_mut().for_each(|v| walk(m, v)),
                _ => {}
            }
        }
        let masked = serde_json::to_value(&v).and_then(|mut json| {
            walk(self, &mut json);
            serde_json::from_value(json)
        });
        masked.unwrap_or(v)
    }
}

/// `halyard with <set> -- <command>`: returns the exit code.
pub async fn run_with(set: String, command: Vec<String>) -> Result<u8> {
    let (Ok(addr), Ok(token)) = (std::env::var(ADDR_ENV), std::env::var(TOKEN_ENV)) else {
        bail!("this works only in a task that Halyard runs");
    };
    let mut stream = TcpStream::connect(&addr)
        .await
        .context("Halyard does not answer")?;
    let mut req = serde_json::to_vec(&Request {
        token,
        set: set.clone(),
    })?;
    req.push(b'\n');
    stream.write_all(&req).await?;
    let mut json = Zeroizing::new(Vec::new());
    stream.read_to_end(&mut json).await?;
    let fields = match serde_json::from_slice(&json).context("Halyard closed the connection")? {
        Reply::Fields(f) => f,
        Reply::Refused(why) => bail!("{why}"),
        Reply::Waiting => {
            eprintln!(
                "halyard: the user has not entered the credentials \"{set}\" yet. They see the \
                 request in Halyard. The command did not run; run it again to go on waiting."
            );
            return Ok(NOT_YET);
        }
    };

    let (program, args) = command.split_first().ok_or_else(|| anyhow!("no command"))?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        .env_remove(ADDR_ENV)
        .env_remove(TOKEN_ENV)
        .envs(fields.iter().map(|f| (&f.name, &f.value)))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("halyard: could not start {program}: {e}");
            return Ok(127);
        }
    };
    let masker = Masker::new(patterns_of(&fields));
    drop(fields);
    let out = child.stdout.take().expect("piped stdout");
    let err = child.stderr.take().expect("piped stderr");
    #[cfg(unix)]
    let _signals = child.id().map(pass_on_signals).transpose()?;
    let (out, err, status) = tokio::join!(
        copy_masked(out, tokio::io::stdout(), masker.clone()),
        copy_masked(err, tokio::io::stderr(), masker),
        child.wait()
    );
    // The reader went away (`| head`): nothing left to do about it.
    let _ = (out, err);
    let status = status?;
    #[cfg(unix)]
    if let Some(sig) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return Ok((128 + sig).clamp(0, 255) as u8);
    }
    Ok(status.code().unwrap_or(1).clamp(0, 255) as u8)
}

/// Stopping `halyard with` stops the command.
#[cfg(unix)]
fn pass_on_signals(child: u32) -> std::io::Result<tokio::task::JoinSet<()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut set = tokio::task::JoinSet::new();
    for (kind, name) in [
        (SignalKind::terminate(), "-TERM"),
        (SignalKind::interrupt(), "-INT"),
        (SignalKind::hangup(), "-HUP"),
    ] {
        let mut sig = signal(kind)?;
        set.spawn(async move {
            while sig.recv().await.is_some() {
                let _ = tokio::process::Command::new("kill")
                    .args([name, &child.to_string()])
                    .status()
                    .await;
            }
        });
    }
    Ok(set)
}

async fn copy_masked(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    mut masker: Option<Masker>,
) -> std::io::Result<()> {
    let mut buf = Zeroizing::new(vec![0u8; 16 * 1024]);
    loop {
        let n = from.read(&mut buf).await?;
        let text = match (&mut masker, n) {
            (None, _) => buf[..n].to_vec(),
            (Some(m), 0) => m.finish(),
            (Some(m), n) => m.push(&buf[..n]),
        };
        to.write_all(&text).await?;
        to.flush().await?;
        if n == 0 {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(name: &str, value: &str, hidden: bool) -> ReplyField {
        ReplyField {
            name: name.into(),
            value: value.into(),
            hidden,
        }
    }

    fn masker(fields: &[ReplyField]) -> Masker {
        Masker::new(patterns_of(fields)).unwrap()
    }

    #[test]
    fn masks_a_value_however_the_output_is_cut() {
        let m = masker(&[field("P", "s3cret", true), field("Q", "s3cret-long", true)]);
        let text = "a s3cret b s3cret-long c s3cre d s3cret";
        let expected = format!("a {MASK} b {MASK} c s3cre d {MASK}");
        for cut in 0..=text.len() {
            for cut2 in cut..=text.len() {
                let mut m = m.clone();
                let mut out = m.push(&text.as_bytes()[..cut]);
                out.extend(m.push(&text.as_bytes()[cut..cut2]));
                out.extend(m.push(&text.as_bytes()[cut2..]));
                out.extend(m.finish());
                assert_eq!(String::from_utf8(out).unwrap(), expected, "{cut} {cut2}");
            }
        }
    }

    #[test]
    fn masks_common_encodings() {
        let m = masker(&[
            field("USER", "anna", false),
            field("PASS", "p\u{e4}ss w\"rd/1", true),
        ]);
        for text in [
            "p\u{e4}ss w\"rd/1",
            "p%C3%A4ss%20w%22rd%2F1",
            "p%c3%a4ss%20w%22rd%2f1",
            "p%C3%A4ss+w%22rd%2F1",
            r#"päss w\"rd/1"#,
            // printf '%s' 'anna:päss w"rd/1' | base64
            "YW5uYTpww6RzcyB3InJkLzE=",
        ] {
            assert_eq!(m.mask(text), MASK, "{text}");
        }
        assert_eq!(m.mask("anna"), "anna", "not hidden");
    }

    #[test]
    fn short_values_are_not_masked() {
        assert!(Masker::new(patterns_of(&[field("PIN", "abc", true)])).is_none());
    }

    #[test]
    fn names_are_checked() {
        for ok in ["staging", "test-2", "a.b_c"] {
            check_set_name(ok).unwrap();
        }
        for bad in ["", "two words", "-x", "a;b", "a/b"] {
            assert!(check_set_name(bad).is_err(), "{bad}");
        }
        for ok in ["STAGING_USER", "_x", "pw2"] {
            check_field_name(ok).unwrap();
        }
        for bad in ["", "2x", "A-B", "A B", "PATH", "LD_PRELOAD", "HALYARD"] {
            assert!(check_field_name(bad).is_err(), "{bad}");
        }
    }
}
