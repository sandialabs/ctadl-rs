//! What a ctadl step has to tell a reader about what it built, beyond the log: each place it
//! analyzed in a way that may miss flows, and each check of its own output that failed. An import
//! or an index writes them next to itself as `notifications.sarif`, a SARIF 2.1.0 log whose one
//! run holds them as `invocations[0].toolExecutionNotifications` and declares their descriptors
//! as `tool.driver.notifications`. `ctadl index` carries its imports' notifications into its own
//! file, and `ctadl query` copies the index's into the SARIF it writes, descriptors included, so
//! it needs to know none of them. Both are built as `ctadl query` builds its own notifications
//! (see [`crate::sarif`]).
//!
//! A notification states one fact, never once per site. Its message has both forms: `text`, and
//! a `message.id` selecting one of its descriptor's `messageStrings` with the `arguments` that
//! fill it, so a consumer can read it without parsing prose. Counts a tool may want to check go
//! in its `properties` too; sites go in the debug log.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use serde_sarif::sarif::{
    Invocation, Notification, PropertyBag, ReportingDescriptor, Run, Sarif, Tool,
};

use crate::sarif;

pub const NOTIFICATIONS_FILE: &str = "notifications.sarif";

/// The `message.id` of a descriptor with a single message string.
pub const DEFAULT_MESSAGE: &str = "default";

/// A kind of notification: its SARIF `reportingDescriptor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    /// `CTADLnnnn.kebab-name`, unique across ctadl, the query's own included.
    pub id: &'static str,
    /// A short name, in sentence case.
    pub name: &'static str,
    /// What one of these means for the results, in one sentence.
    pub description: &'static str,
    /// Its `messageStrings`: each `message.id` and the template its `{n}` arguments fill.
    pub messages: &'static [(&'static str, &'static str)],
}

impl Descriptor {
    /// The text of message `message_id` with `arguments` filled in.
    ///
    /// # Panics
    /// If this descriptor has no message `message_id`.
    pub fn render(&self, message_id: &str, arguments: &[String]) -> String {
        let (_, template) = self
            .messages
            .iter()
            .find(|(id, _)| *id == message_id)
            .unwrap_or_else(|| panic!("{} has no message `{message_id}`", self.id));
        arguments
            .iter()
            .enumerate()
            .fold(template.to_string(), |text, (i, arg)| {
                text.replace(&format!("{{{i}}}"), arg)
            })
    }

    fn reporting_descriptor(&self) -> ReportingDescriptor {
        sarif::notification_descriptor_multi(self.id, self.name, self.description, self.messages)
    }
}

/// A function `--mem2reg full` promoted fully where an escaped address reaches a promoted slot in
/// a way the reloads do not cover. One per function; the arguments are the function and the
/// kinds of escape.
pub const STACK_SLOTS_PROMOTED_FULLY: Descriptor = Descriptor {
    id: "CTADL0104.stack-slots-promoted-fully",
    name: "Stack slots promoted fully",
    description: "A function's stack slots were promoted although an escaped address reaches \
                  them, so flows through those slots may be missing.",
    messages: &[(
        DEFAULT_MESSAGE,
        "mem2reg full: {0}: frame address escapes ({1}); flows through those slots may be missed",
    )],
};

/// What the dex frontend's split of R8-merged classes did, for the record: its counts are in
/// `properties`. One per import that has merged classes.
pub const MERGED_CLASSES_SPLIT: Descriptor = Descriptor {
    id: "CTADL0105.merged-classes-split",
    name: "Merged classes split",
    description: "The dex frontend split classes R8 merged into one per class id.",
    messages: &[(DEFAULT_MESSAGE, "split {0} merged classes")],
};

/// The split left merged methods live, so calls on a merged object take on every lambda merged
/// into its class. One per failed check, which its `message.id` names.
pub const MERGED_CLASSES_NOT_SPLIT: Descriptor = Descriptor {
    id: "CTADL0106.merged-classes-not-split",
    name: "Merged classes not split",
    description: "Some R8-merged classes stay merged, so the results may hold false flows \
                  across the lambdas merged into them.",
    messages: &[
        (
            "overCap",
            "{0} merged classes have more than {1} ids and stay merged; their methods are the \
             union of every lambda behind them",
        ),
        (
            "notClosed",
            "{0} of {1} split classes still have live merged methods (an object of the class \
             itself may exist); calls resolved by class hierarchy reach the union of every arm",
        ),
        (
            "unresolvedAllocations",
            "{0} of {1} allocations of merged classes have no known id and build the merged class \
             instead of its split class",
        ),
        (
            "cloneStatements",
            "the clones of merged methods hold {0} of the program's {1} statements; a clone \
             should keep only its own id's arm",
        ),
    ],
};

/// How many call edges reach large merged methods the split left live, for the record. One per
/// index of a program with such methods.
pub const MERGED_METHOD_CALLS: Descriptor = Descriptor {
    id: "CTADL0107.merged-method-calls",
    name: "Calls to live merged methods",
    description: "Calls that reach merged methods the class split left live.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0} of {1} call edges reach one of {2} large merged methods the class split left live",
    )],
};

/// Many calls reach large merged methods the split left live. One per index.
pub const MERGED_METHOD_CALLS_HIGH: Descriptor = Descriptor {
    id: "CTADL0108.many-merged-method-calls",
    name: "Many calls to live merged methods",
    description: "Many calls reach merged methods the class split left live, so the results may \
                  hold false flows across the lambdas merged into them.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0} call edges reach {1} large merged methods the class split left live; each such call \
         takes on every lambda merged into the method's class",
    )],
};

/// A function found to be a heap allocator by its shape rather than its name. One per function;
/// the arguments are the function, its kind, and whether the models skipped its body. A warning
/// when they did, since a wrong pick drops every flow through that body.
pub const ALLOCATOR_BY_SHAPE: Descriptor = Descriptor {
    id: "CTADL0109.allocator-by-shape",
    name: "Allocator found by shape",
    description: "A function was found to be a heap allocator by its shape; if its body was \
                  skipped and the pick is wrong, flows through it are missing.",
    messages: &[
        (
            "skipped",
            "{0} looks like '{1}' (allocator(F, by = \"shape\")) and its body was skipped; if it \
             is not an allocator, keep it with analyze(F)",
        ),
        (
            "analyzed",
            "{0} looks like '{1}' (allocator(F, by = \"shape\")); its body was analyzed",
        ),
    ],
};

/// An indirect call whose callee path no target label reached. It is zero assignments (S10 of
/// `docs/ir.md`): flows through it are missing. One per function, with the count of such calls
/// and the smallest callee path by name as an example.
pub const UNRESOLVED_INDIRECT_CALL: Descriptor = Descriptor {
    id: "CTADL0110.unresolved-indirect-call",
    name: "Unresolved indirect call",
    description: "An indirect call has no target, so it is analyzed as doing nothing and flows \
                  through it are missing.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0}: {1} indirect call(s) with no target, such as the call through {2}; each does nothing",
    )],
};

/// A call to a function with no body and no model. It is zero assignments (S10 of
/// `docs/ir.md`): flows through it are missing. One per callee, with the count of call sites
/// and the caller with the smallest name as an example.
pub const CALL_WITHOUT_BODY: Descriptor = Descriptor {
    id: "CTADL0111.call-without-body",
    name: "Call to a function without a body",
    description: "A called function has neither a body nor a model, so its calls are analyzed as \
                  doing nothing and flows through them are missing.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0} has no body and no model; {1} call(s) to it do nothing, such as the one in {2}",
    )],
};

/// Code a frontend could not read and left out, so flows through it are missing. One per import
/// and kind, which its `message.id` names: `methods` imported without a body, or left out when
/// their definition could not be read, `classes` left out whole, `externs` (called methods) given
/// no function, `files` (source files that do not compile) left out whole. The `count` property
/// counts them and the `dropped` property lists each, with its error.
pub const CODE_DROPPED: Descriptor = Descriptor {
    id: "CTADL0112.code-dropped",
    name: "Code dropped",
    description: "The frontend could not read some methods, classes or files and left them out, \
                  so flows through them are missing.",
    messages: &[
        (
            "methods",
            "{0} method(s) could not be lowered and were imported without a body, such as {1}",
        ),
        (
            "classes",
            "{0} class(es) could not be read and were left out, such as {1}",
        ),
        (
            "externs",
            "{0} called method(s) could not be read and have no function, such as {1}",
        ),
        (
            "files",
            "{0} file(s) could not be compiled and were left out, such as {1}",
        ),
    ],
};

/// Dex `invoke-custom` call sites, whose target a bootstrap method picks at run time. Each is a
/// call with no target, so zero assignments (S10 of `docs/ir.md`): flows through it are missing.
/// One per import, with the counts of call sites and of the methods holding them, and up to three
/// of those methods, the smallest signatures, as examples.
pub const INVOKE_CUSTOM_WITHOUT_TARGET: Descriptor = Descriptor {
    id: "CTADL0113.invoke-custom-without-target",
    name: "invoke-custom without a target",
    description: "Dex invoke-custom calls have no target, so they are analyzed as doing nothing \
                  and flows through them are missing.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0} invoke-custom call(s) in {1} method(s), such as {2}, have no target; each does \
         nothing",
    )],
};

/// Calls the Dex frontend dropped to a massive key dispatcher: a lookup by `int` key that branches
/// on it many ways and returns an object, called with a key that is not a constant or whose
/// specialization was not made. Kept, the call would bring every object the dispatcher builds to
/// its result. Dropped, it is zero assignments (S10 of `docs/ir.md`), which is unsound by design:
/// flows through it are missing. One per dispatcher, with the count of calls and the smallest
/// caller as an example.
pub const MASSIVE_DISPATCHER_CALLS_DROPPED: Descriptor = Descriptor {
    id: "CTADL0117.massive-dispatcher-calls-dropped",
    name: "Calls to a massive dispatcher dropped",
    description: "Calls to a lookup by key that can build very many objects were dropped rather \
                  than resolved to all of them, so they are analyzed as doing nothing and flows \
                  through them are missing.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0} is a massive key dispatcher; {1} call(s) to it with an unknown key, or one it is \
         not specialized for, were dropped (unsound by design) and do nothing, such as the one \
         in {2}",
    )],
};

/// Syntax a source frontend met but does not lower in full, so flows through it may be missing.
/// One per import and kind of gap, which its `message.id` names: `kinds`, constructs of a kind
/// the frontend has no lowering for, counted by kind in the `kinds` property and in all in
/// `count`; `wholeGlobalWrites`, PHP writes to a whole superglobal, which are dropped, counted in
/// `count`.
pub const SYNTAX_NOT_LOWERED: Descriptor = Descriptor {
    id: "CTADL0118.syntax-not-lowered",
    name: "Syntax not lowered",
    description: "The frontend met syntax it does not lower in full, so flows through it may be \
                  missing.",
    messages: &[
        (
            "kinds",
            "{0} construct(s) of {1} kind(s) the frontend does not handle were not lowered in \
             full, such as {2}",
        ),
        (
            "wholeGlobalWrites",
            "{0} write(s) to a whole superglobal were dropped; reads of its elements do not see \
             the values written",
        ),
    ],
};

/// An index whose fixpoint stopped at its time or memory limit, so its tables hold only what was
/// derived by then. One per such index; its `message.id` and its `stopReason` property, `timeout`
/// or `memory-limit`, say which limit. Arguments of `timeout`: the limit and the seconds the
/// fixpoint ran; the `timeoutSecs` property holds the limit. Arguments of `memory-limit`: the
/// limit and the footprint at the stop, each in GiB with one decimal (`16.0`), as the caller
/// formats them, and the seconds the fixpoint ran; the `memoryLimitBytes` and `footprintBytes`
/// properties hold the two sizes exactly, in bytes. When no function is a [`HEAVY_FUNCTION`],
/// `topSharePercent` holds the largest share of `locals` rows any one function had.
pub const INDEX_STOPPED: Descriptor = Descriptor {
    id: "CTADL0114.index-stopped",
    name: "Index stopped before its fixpoint",
    description: "The index stopped at its time or memory limit before reaching a fixpoint, so \
                  every result from it may be missing flows.",
    messages: &[
        (
            "timeout",
            "the index stopped at its {0} s limit before reaching a fixpoint; every result from \
             it may be missing flows",
        ),
        (
            "memory-limit",
            "the index stopped at its memory limit of {0} GiB ({1} GiB in use) before \
             reaching a fixpoint; every result from it may be missing flows",
        ),
    ],
};

/// A function holding a large share of an [`INDEX_STOPPED`] index's rows of one relation when
/// it stopped, with the model line that indexes it without its body. One per such function,
/// after the index's [`INDEX_STOPPED`]. Arguments: the function's full name, its rows, all
/// rows, its share in percent, the relation, the seconds the fixpoint ran, and the model line.
/// Properties: `function`, `relation`, `rows`, `totalRows`, `sharePercent` and `model`.
pub const HEAVY_FUNCTION: Descriptor = Descriptor {
    id: "CTADL0115.heavy-function",
    name: "Function dominates the index",
    description: "One function held a large share of the index's rows when it stopped before its \
                  fixpoint; skipping its body may let the index reach a fixpoint.",
    messages: &[(
        DEFAULT_MESSAGE,
        "{0} holds {1} of {2} `{4}` rows ({3}%) when the index stopped after {5} s. To index \
         without its body, losing every flow through it and the calls it makes unless a \
         propagation model keeps them, add to a model file: {6}",
    )],
};

/// A notification's SARIF `level`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// For the record: nothing is wrong.
    Note,
    /// The results may be missing flows, or hold false ones.
    Warning,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Note => "note",
            Level::Warning => "warning",
        }
    }
}

/// Where notifications carried into an index came from, recorded on each as a property.
#[derive(Debug, Clone, Copy)]
pub enum Origin<'a> {
    /// An import the index read: `properties.import` names it.
    Import(&'a str),
    /// A summary project the index read: `properties.summaryProject` names it.
    SummaryProject(&'a str),
}

/// A set of notifications and the descriptors they use, and when the step that made them began.
#[derive(Debug, Default, Clone)]
pub struct Notifications {
    start_time_utc: Option<String>,
    descriptors: BTreeMap<String, ReportingDescriptor>,
    notifications: Vec<Notification>,
    /// The positions in `notifications` of those with each (descriptor id, message text), which
    /// equal notifications share: [`Notifications::insert`] compares a new one only with these
    /// rather than with every one.
    by_text: HashMap<(Option<String>, Option<String>), Vec<usize>>,
}

impl Notifications {
    /// None yet, for a step that begins now: [`Notifications::save`] records the time as the
    /// invocation's `startTimeUtc`.
    pub fn new() -> Self {
        Notifications {
            start_time_utc: Some(sarif::utc_timestamp()),
            ..Notifications::default()
        }
    }

    /// Adds a notification of kind `descriptor` with message `message_id` filled from
    /// `arguments`, unless an equal one is already here.
    ///
    /// # Panics
    /// If `descriptor` has no message `message_id`.
    pub fn push(
        &mut self,
        descriptor: &Descriptor,
        message_id: &str,
        level: Level,
        arguments: Vec<String>,
        properties: BTreeMap<String, serde_json::Value>,
    ) {
        let text = descriptor.render(message_id, &arguments);
        self.descriptors
            .entry(descriptor.id.to_string())
            .or_insert_with(|| descriptor.reporting_descriptor());
        self.insert(sarif::notification_with_message_id(
            descriptor.id,
            message_id,
            level.as_str(),
            arguments,
            text,
            properties,
        ));
    }

    /// Adds the [`CODE_DROPPED`] notification of `dropped`, each a name and its error, unless it
    /// is empty. `kind` is its message id. The list is sorted by name, so the examples are the
    /// smallest names.
    ///
    /// # Panics
    /// If `kind` is not one of [`CODE_DROPPED`]'s message ids.
    pub fn push_code_dropped(&mut self, kind: &str, mut dropped: Vec<(String, String)>) {
        /// The names the message shows; the `dropped` property holds them all.
        const SHOWN: usize = 3;
        if dropped.is_empty() {
            return;
        }
        dropped.sort_unstable();
        log::warn!(
            "{} {kind} dropped, such as {}: {}",
            dropped.len(),
            dropped[0].0,
            dropped[0].1
        );
        let mut shown: Vec<&str> = dropped
            .iter()
            .take(SHOWN)
            .map(|(n, _)| n.as_str())
            .collect();
        if dropped.len() > SHOWN {
            shown.push("...");
        }
        let arguments = vec![dropped.len().to_string(), shown.join(", ")];
        let list: Vec<serde_json::Value> = dropped
            .iter()
            .map(|(name, error)| serde_json::json!({"name": name, "error": error}))
            .collect();
        self.push(
            &CODE_DROPPED,
            kind,
            Level::Warning,
            arguments,
            [
                ("count".to_string(), serde_json::json!(dropped.len())),
                ("dropped".to_string(), serde_json::Value::Array(list)),
            ]
            .into_iter()
            .collect(),
        );
    }

    /// Adds the [`SYNTAX_NOT_LOWERED`] `kinds` notification of `kinds`, each a construct kind and
    /// how often the import met it, unless it is empty. The examples are the most frequent kinds,
    /// each with its count.
    pub fn push_syntax_not_lowered<'k>(
        &mut self,
        kinds: impl IntoIterator<Item = (&'k str, usize)>,
    ) {
        /// The kinds the message shows; the `kinds` property holds them all.
        const SHOWN: usize = 3;
        let kinds: BTreeMap<&str, usize> = kinds.into_iter().collect();
        if kinds.is_empty() {
            return;
        }
        let count: usize = kinds.values().sum();
        let mut by_count: Vec<(&str, usize)> = kinds.iter().map(|(k, n)| (*k, *n)).collect();
        by_count.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        let mut shown: Vec<String> = by_count
            .iter()
            .take(SHOWN)
            .map(|(k, n)| format!("{k} ({n})"))
            .collect();
        if by_count.len() > SHOWN {
            shown.push("...".to_string());
        }
        log::warn!("{count} construct(s) not lowered in full, by kind: {kinds:?}");
        self.push(
            &SYNTAX_NOT_LOWERED,
            "kinds",
            Level::Warning,
            vec![count.to_string(), kinds.len().to_string(), shown.join(", ")],
            [
                ("count".to_string(), serde_json::json!(count)),
                ("kinds".to_string(), serde_json::json!(kinds)),
            ]
            .into_iter()
            .collect(),
        );
    }

    /// Adds every notification of `other`, and the descriptors they use. With `origin`, each
    /// records it in its properties unless it already names one of that kind.
    pub fn extend(&mut self, other: Notifications, origin: Option<Origin<'_>>) {
        let origin = origin.map(|origin| match origin {
            Origin::Import(name) => ("import", name),
            Origin::SummaryProject(name) => ("summaryProject", name),
        });
        for (id, descriptor) in other.descriptors {
            self.descriptors.entry(id).or_insert(descriptor);
        }
        for mut notification in other.notifications {
            if let Some((key, name)) = origin {
                notification
                    .properties
                    .get_or_insert_with(|| PropertyBag::builder().build())
                    .additional_properties
                    .entry(key.to_string())
                    .or_insert_with(|| serde_json::json!(name));
            }
            self.insert(notification);
        }
    }

    fn insert(&mut self, notification: Notification) {
        let key = (
            descriptor_id(&notification).map(str::to_string),
            notification.message.text.clone(),
        );
        let same_text = self.by_text.entry(key).or_default();
        if !same_text
            .iter()
            .any(|&i| self.notifications[i] == notification)
        {
            same_text.push(self.notifications.len());
            self.notifications.push(notification);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.notifications.is_empty()
    }

    pub fn len(&self) -> usize {
        self.notifications.len()
    }

    pub fn notifications(&self) -> &[Notification] {
        &self.notifications
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &ReportingDescriptor> {
        self.descriptors.values()
    }

    /// The notifications of kind `descriptor`.
    pub fn of<'a>(&'a self, descriptor: &'a Descriptor) -> impl Iterator<Item = &'a Notification> {
        self.notifications
            .iter()
            .filter(move |n| descriptor_id(n) == Some(descriptor.id))
    }

    /// Writes these to `dir`'s `notifications.sarif`, compact, replacing what was there. The
    /// invocation records this process's command line, which says which step wrote them, and
    /// ends now.
    pub fn save(&self, dir: impl AsRef<Path>) -> std::io::Result<()> {
        let mut driver = sarif::driver();
        driver.notifications = Some(self.descriptors.values().cloned().collect());
        let mut invocation = Invocation::builder()
            .execution_successful(true)
            .command_line(sarif::command_line())
            .arguments(sarif::arguments())
            .end_time_utc(sarif::utc_timestamp())
            .tool_execution_notifications(self.notifications.clone())
            .build();
        invocation.start_time_utc = self.start_time_utc.clone();
        let run = Run::builder()
            .tool(Tool::builder().driver(driver).build())
            .invocations(vec![invocation])
            .build();
        let text =
            serde_json::to_string(&sarif::document(None, &run)).map_err(std::io::Error::other)?;
        std::fs::write(dir.as_ref().join(NOTIFICATIONS_FILE), text)
    }

    /// The notifications in `dir`'s `notifications.sarif`. A step that wrote no file has none.
    pub fn load(dir: impl AsRef<Path>) -> std::io::Result<Notifications> {
        let path = dir.as_ref().join(NOTIFICATIONS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Notifications::default());
            }
            Err(e) => return Err(e),
        };
        let sarif: Sarif = serde_json::from_str(&text).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("{}: {e}", path.display()),
            )
        })?;
        let mut out = Notifications::default();
        for run in sarif.runs {
            for descriptor in run.tool.driver.notifications.into_iter().flatten() {
                out.descriptors
                    .entry(descriptor.id.clone())
                    .or_insert(descriptor);
            }
            for invocation in run.invocations.into_iter().flatten() {
                for notification in invocation
                    .tool_execution_notifications
                    .into_iter()
                    .flatten()
                {
                    out.insert(notification);
                }
            }
        }
        Ok(out)
    }
}

/// The id of the descriptor `notification` refers to.
pub fn descriptor_id(notification: &Notification) -> Option<&str> {
    notification.descriptor.as_ref()?.id.as_deref()
}

/// `notification`'s message text.
pub fn text(notification: &Notification) -> &str {
    notification.message.text.as_deref().unwrap_or_default()
}

/// The property `key` of `notification`, if it has one.
pub fn property<'a>(notification: &'a Notification, key: &str) -> Option<&'a serde_json::Value> {
    notification
        .properties
        .as_ref()?
        .additional_properties
        .get(key)
}

/// The integer property `key` of `notification`, if it has one.
pub fn property_u64(notification: &Notification, key: &str) -> Option<u64> {
    property(notification, key)?.as_u64()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: Descriptor = Descriptor {
        id: "CTADL9999.test-kind",
        name: "Test kind",
        description: "A notification for the tests.",
        messages: &[
            (DEFAULT_MESSAGE, "{0} was analyzed loosely"),
            ("other", "{0} and {1}"),
        ],
    };

    fn count(n: u64) -> BTreeMap<String, serde_json::Value> {
        [("count".to_string(), serde_json::json!(n))].into()
    }

    #[test]
    fn save_then_load_keeps_notifications_and_descriptors() {
        let dir = tempfile::tempdir().unwrap();
        let mut n = Notifications::new();
        for _ in 0..2 {
            n.push(
                &KIND,
                DEFAULT_MESSAGE,
                Level::Warning,
                vec!["f".into()],
                count(3),
            );
        }
        n.save(dir.path()).unwrap();

        let back = Notifications::load(dir.path()).unwrap();
        assert_eq!(back.len(), 1, "an equal notification is kept once");
        let only = &back.notifications()[0];
        assert_eq!(descriptor_id(only), Some(KIND.id));
        assert_eq!(text(only), "f was analyzed loosely");
        assert_eq!(only.message.id.as_deref(), Some(DEFAULT_MESSAGE));
        assert_eq!(only.message.arguments, Some(vec!["f".to_string()]));
        assert_eq!(property_u64(only, "count"), Some(3));
        assert_eq!(only.level, Some(serde_json::json!("warning")));
        assert_eq!(back.of(&KIND).count(), 1);
        let declared: Vec<_> = back.descriptors().collect();
        assert_eq!(declared.len(), 1);
        assert_eq!(
            declared[0].message_strings.as_ref().map(|m| m.len()),
            Some(2)
        );

        let file = std::fs::read_to_string(dir.path().join(NOTIFICATIONS_FILE)).unwrap();
        assert!(!file.contains('\n'), "written compact: {file}");
        let doc: serde_json::Value = serde_json::from_str(&file).unwrap();
        let keys: Vec<_> = doc.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["version", "$schema", "runs"]);
        let run = &doc["runs"][0];
        assert_eq!(run["tool"]["driver"]["name"], sarif::TOOL_NAME);
        assert_eq!(run["tool"]["driver"]["version"], sarif::TOOL_VERSION);
        let invocation = &run["invocations"][0];
        assert_eq!(invocation["commandLine"], sarif::command_line());
        assert!(invocation["startTimeUtc"].is_string());
        assert!(invocation["endTimeUtc"].is_string());
    }

    #[test]
    fn a_missing_file_has_no_notifications() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Notifications::load(dir.path()).unwrap().is_empty());
    }

    #[test]
    fn render_fills_the_selected_message() {
        assert_eq!(KIND.render("other", &["a".into(), "b".into()]), "a and b");
    }

    #[test]
    fn stop_descriptors_fill_every_placeholder() {
        let args = |n: usize| (0..n).map(|i| format!("<arg{i}>")).collect::<Vec<_>>();
        let cases = [
            (&INDEX_STOPPED, "timeout", 2, 1),
            (&INDEX_STOPPED, "memory-limit", 3, 2),
            (&HEAVY_FUNCTION, DEFAULT_MESSAGE, 7, 7),
        ];
        for descriptor in [&INDEX_STOPPED, &HEAVY_FUNCTION] {
            let ids: Vec<_> = descriptor.messages.iter().map(|(id, _)| *id).collect();
            let tested: Vec<_> = cases
                .iter()
                .filter(|case| case.0 == descriptor)
                .map(|case| case.1)
                .collect();
            assert_eq!(ids, tested, "{}", descriptor.id);
        }
        for (descriptor, message, arguments, used) in cases {
            let text = descriptor.render(message, &args(arguments));
            assert!(!text.contains('{'), "{} {message}: {text}", descriptor.id);
            for arg in &args(used) {
                assert!(
                    text.contains(arg.as_str()),
                    "{} {message} lacks {arg}: {text}",
                    descriptor.id
                );
            }
        }
        assert_eq!(
            INDEX_STOPPED.render("memory-limit", &["16.0".into(), "16.2".into(), "41".into()]),
            "the index stopped at its memory limit of 16.0 GiB (16.2 GiB in use) before reaching \
             a fixpoint; every result from it may be missing flows"
        );
    }

    #[test]
    fn syntax_not_lowered_shows_the_most_frequent_kinds() {
        let mut n = Notifications::default();
        n.push_syntax_not_lowered([]);
        assert!(n.is_empty());
        n.push_syntax_not_lowered([("d", 1), ("b", 3), ("a", 2), ("c", 2)]);
        let only = &n.notifications()[0];
        assert_eq!(
            text(only),
            "8 construct(s) of 4 kind(s) the frontend does not handle were not lowered in full, \
             such as b (3), a (2), c (2), ..."
        );
        assert_eq!(property_u64(only, "count"), Some(8));
        assert_eq!(
            property(only, "kinds"),
            Some(&serde_json::json!({"a": 2, "b": 3, "c": 2, "d": 1}))
        );
    }

    #[test]
    #[should_panic(expected = "has no message `missing`")]
    fn an_unknown_message_id_panics() {
        KIND.render("missing", &[]);
    }

    #[test]
    fn extend_records_the_origin_once() {
        let mut import = Notifications::default();
        import.push(
            &KIND,
            DEFAULT_MESSAGE,
            Level::Note,
            vec!["f".into()],
            BTreeMap::new(),
        );
        let mut summary_index = Notifications::default();
        summary_index.extend(import, Some(Origin::Import("lib")));
        let mut app = Notifications::default();
        app.extend(summary_index, Some(Origin::SummaryProject("libproj")));
        let mut again = Notifications::default();
        again.extend(app.clone(), Some(Origin::Import("other")));

        assert_eq!(app.len(), 1);
        let only = &app.notifications()[0];
        assert_eq!(text(only), "f was analyzed loosely");
        assert_eq!(property(only, "import"), Some(&serde_json::json!("lib")));
        assert_eq!(
            property(&again.notifications()[0], "import"),
            Some(&serde_json::json!("lib")),
            "an import already named is not renamed"
        );
        assert_eq!(
            property(only, "summaryProject"),
            Some(&serde_json::json!("libproj"))
        );
        assert_eq!(app.descriptors().count(), 1);
    }
}
