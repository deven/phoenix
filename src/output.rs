// -*- Rust -*-
//
// Output which a session can receive: messages, notices of what others do, and responses to commands.
//
// Copyright 1992-2026 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::discussion::Discussion;
use crate::editor::Editor;
use crate::name::Name;
use crate::sendlist::Sendlist;
use crate::session::Session;
use crate::text::Text;
use crate::timestamp::Timestamp;
use std::sync::Arc;

// Message types.  (The C++ used the PublicMessage and PrivateMessage OutputType values.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageType {
    Public,
    Private,
}

// Classifications of Output subclasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputClass {
    UnknownClass,
    TextClass,
    MessageClass,
    NotificationClass,
}

// An output object: the common fields of the C++ OutputObj base class, wrapping the data of the subclass in OutputKind.
#[derive(Debug)]
pub struct Output {
    pub time: Timestamp,  // Output timestamp.
    pub kind: OutputKind, // Output object, by type.
}

// Output objects, by type, in the order "output.h" declares them.
#[derive(Debug)]
pub enum OutputKind {
    Text(TextOutput),
    Interaction(Interaction),
    Message(Message),
    EntryNotify(EntryNotify),
    ExitNotify(ExitNotify),
    TransferNotify(TransferNotify),
    AttachNotify(AttachNotify),
    DetachNotify(DetachNotify),
    HereNotify(HereNotify),
    AwayNotify(AwayNotify),
    BusyNotify(BusyNotify),
    GoneNotify(GoneNotify),
    CreateNotify(CreateNotify),
    DestroyNotify(DestroyNotify),
    JoinNotify(JoinNotify),
    QuitNotify(QuitNotify),
    PublicNotify(PublicNotify),
    PrivateNotify(PrivateNotify),
    PermitNotify(PermitNotify),
    DepermitNotify(DepermitNotify),
    AppointNotify(AppointNotify),
    UnappointNotify(UnappointNotify),
    RenameNotify(RenameNotify),
}

impl Output {
    // Get the output classification.  (The C++ OutputObj::Class field.)
    pub fn class(&self) -> OutputClass {
        match &self.kind {
            OutputKind::Text(_) => OutputClass::TextClass,
            OutputKind::Interaction(_) => OutputClass::TextClass,
            OutputKind::Message(_) => OutputClass::MessageClass,
            _ => OutputClass::NotificationClass,
        }
    }

    // Could this output reach the recipient more than once?  (Only a message could.)
    pub fn multi_path(&self, recipient: &Session) -> bool {
        match &self.kind {
            OutputKind::Message(message) => message.0.to.multi_path(recipient),
            _ => false,
        }
    }

    // Output this object to the editor of a connection.  (The C++ virtual output() function.)  The time is passed on because
    // the C++ subclasses read it from the base class.
    pub fn output(&self, editor: &Editor) {
        match &self.kind {
            OutputKind::Text(obj) => obj.output(&self.time, editor),
            OutputKind::Interaction(obj) => obj.output(&self.time, editor),
            OutputKind::Message(obj) => obj.output(&self.time, editor),
            OutputKind::EntryNotify(obj) => obj.output(&self.time, editor),
            OutputKind::ExitNotify(obj) => obj.output(&self.time, editor),
            OutputKind::TransferNotify(obj) => obj.output(&self.time, editor),
            OutputKind::AttachNotify(obj) => obj.output(&self.time, editor),
            OutputKind::DetachNotify(obj) => obj.output(&self.time, editor),
            OutputKind::HereNotify(obj) => obj.output(&self.time, editor),
            OutputKind::AwayNotify(obj) => obj.output(&self.time, editor),
            OutputKind::BusyNotify(obj) => obj.output(&self.time, editor),
            OutputKind::GoneNotify(obj) => obj.output(&self.time, editor),
            OutputKind::CreateNotify(obj) => obj.output(&self.time, editor),
            OutputKind::DestroyNotify(obj) => obj.output(&self.time, editor),
            OutputKind::JoinNotify(obj) => obj.output(&self.time, editor),
            OutputKind::QuitNotify(obj) => obj.output(&self.time, editor),
            OutputKind::PublicNotify(obj) => obj.output(&self.time, editor),
            OutputKind::PrivateNotify(obj) => obj.output(&self.time, editor),
            OutputKind::PermitNotify(obj) => obj.output(&self.time, editor),
            OutputKind::DepermitNotify(obj) => obj.output(&self.time, editor),
            OutputKind::AppointNotify(obj) => obj.output(&self.time, editor),
            OutputKind::UnappointNotify(obj) => obj.output(&self.time, editor),
            OutputKind::RenameNotify(obj) => obj.output(&self.time, editor),
        }
    }
}

// Generate the From conversions which wrap an object in an Output, and in an Arc<Output> to enqueue it.  The conversion
// is the moment the C++ OutputObj base constructor ran, so the timestamp is set here.
macro_rules! output_from {
    ($variant:ident) => {
        output_from!($variant => $variant);
    };
    ($variant:ident => $kind:ident) => {
        impl From<$variant> for Output {
            fn from(obj: $variant) -> Self {
                Output { time: Timestamp::now(), kind: OutputKind::$kind(obj) }
            }
        }

        impl From<$variant> for Arc<Output> {
            fn from(obj: $variant) -> Self {
                Arc::new(Output::from(obj))
            }
        }
    };
}

output_from!(TextOutput => Text);
output_from!(Interaction);
output_from!(ExitNotify);
output_from!(TransferNotify);
output_from!(AttachNotify);
output_from!(DetachNotify);
output_from!(HereNotify);
output_from!(AwayNotify);
output_from!(BusyNotify);
output_from!(GoneNotify);
output_from!(CreateNotify);
output_from!(DestroyNotify);
output_from!(JoinNotify);
output_from!(QuitNotify);
output_from!(PublicNotify);
output_from!(PrivateNotify);
output_from!(PermitNotify);
output_from!(DepermitNotify);
output_from!(AppointNotify);
output_from!(UnappointNotify);
output_from!(RenameNotify);

// A message's own time (set in Message::new()) is the output's time.
impl From<Message> for Output {
    fn from(message: Message) -> Self {
        Output { time: message.time(), kind: OutputKind::Message(message) }
    }
}

impl From<Message> for Arc<Output> {
    fn from(message: Message) -> Self {
        Arc::new(Output::from(message))
    }
}

// An entry notification is given its time (the time of the sign-on), which is the output's time.
impl From<EntryNotify> for Output {
    fn from(obj: EntryNotify) -> Self {
        Output { time: obj.time, kind: OutputKind::EntryNotify(obj) }
    }
}

impl From<EntryNotify> for Arc<Output> {
    fn from(obj: EntryNotify) -> Self {
        Arc::new(Output::from(obj))
    }
}

#[derive(Debug)]
pub struct TextOutput {
    pub text: Text,
}

impl TextOutput {
    pub fn new(text: impl Into<Text>) -> Self {
        TextOutput { text: text.into() }
    }

    pub fn output(&self, _time: &Timestamp, editor: &Editor) {
        editor.output(&self.text);
    }
}

// An input line and the response to it, as recorded in the session history.
#[derive(Debug)]
pub struct Interaction {
    pub terminal: usize,    // ID of the terminal the line was typed on
    pub line: Option<Text>, // input line (None if it wasn't echoed)
    pub response: Text,     // response to the line
}

impl Interaction {
    pub fn new(terminal: usize, line: Option<Text>, response: impl Into<Text>) -> Self {
        Interaction { terminal, line, response: response.into() }
    }

    // The terminal the line was typed on already shows it, so only the response is output there.  Any other terminal
    // (another one attached to the session, or one which attaches later) gets the line first, as if typed there.
    pub fn output(&self, _time: &Timestamp, editor: &Editor) {
        if editor.terminal_id() != Some(self.terminal)
            && let Some(line) = &self.line
        {
            editor.output(line);
            editor.output_char('\n');
        }
        editor.output(&self.response);
    }
}

// Message handle.  (This is cheap to clone; all clones refer to the same message.)
#[derive(Debug, Clone)]
pub struct Message(pub Arc<MessageInner>);

#[derive(Debug)]
pub struct MessageInner {
    pub message_type: MessageType,
    pub from: Name,
    pub to: Arc<Sendlist>,
    pub text: Text,
    pub time: Timestamp,
}

impl Message {
    pub fn new(message_type: MessageType, sender: Name, dest: Arc<Sendlist>, msg: impl Into<Text>) -> Self {
        let inner = MessageInner { message_type, from: sender, to: dest, text: msg.into(), time: Timestamp::new(0) };
        Message(Arc::new(inner))
    }

    pub fn message_type(&self) -> MessageType {
        self.0.message_type
    }

    pub fn time(&self) -> Timestamp {
        self.0.time
    }

    pub fn text(&self) -> &Text {
        &self.0.text
    }

    pub fn to(&self) -> &Sendlist {
        &self.0.to
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        editor.print_message(self.0.message_type, *time, &self.0.from, &self.0.to, &self.0.text);
    }
}

#[derive(Debug)]
pub struct EntryNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl EntryNotify {
    pub fn new(who: Name, when: i64) -> Self {
        EntryNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has entered Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct ExitNotify {
    pub name: Name,
}

impl ExitNotify {
    pub fn new(who: Name) -> Self {
        ExitNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has left Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct TransferNotify {
    pub name: Name,
}

impl TransferNotify {
    pub fn new(who: Name) -> Self {
        TransferNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has transferred to new connection. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct AttachNotify {
    pub name: Name,
}

impl AttachNotify {
    pub fn new(who: Name) -> Self {
        AttachNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} is now attached. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct DetachNotify {
    pub name: Name,
    pub intentional: bool,
}

impl DetachNotify {
    pub fn new(who: Name, i: bool) -> Self {
        DetachNotify { name: who, intentional: i }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        let intentionally = if self.intentional { "intentionally" } else { "accidentally" };
        editor.output(&format!("*** {name} has {intentionally} detached. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct HereNotify {
    pub name: Name,
}

impl HereNotify {
    pub fn new(who: Name) -> Self {
        HereNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} is now here. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct AwayNotify {
    pub name: Name,
}

impl AwayNotify {
    pub fn new(who: Name) -> Self {
        AwayNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} is now away. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct BusyNotify {
    pub name: Name,
}

impl BusyNotify {
    pub fn new(who: Name) -> Self {
        BusyNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} is now busy. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct GoneNotify {
    pub name: Name,
}

impl GoneNotify {
    pub fn new(who: Name) -> Self {
        GoneNotify { name: who }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let stamp = time.stamp();
        editor.output(&format!("*** {name} is now gone. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct CreateNotify {
    pub discussion: Discussion,
    pub public: bool, // Was discussion public at the time?
}

impl CreateNotify {
    pub fn new(d: Discussion) -> Self {
        let public = d.is_public();
        CreateNotify { discussion: d, public }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let discussion = &self.discussion;
        let Some(creator) = &discussion.creator() else { return };
        let disc = &discussion.name();
        let title = &discussion.title();
        let stamp = time.stamp();
        if self.public {
            editor.output(&format!("*** {creator} has created discussion {disc}, \"{title}\". [{stamp}] ***\n"));
        } else {
            editor.output(&format!("*** {creator} has created private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct DestroyNotify {
    pub discussion: Discussion,
    pub name: Name,
}

impl DestroyNotify {
    pub fn new(d: &Discussion, s: &Session) -> Self {
        DestroyNotify { discussion: d.clone(), name: s.name() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has destroyed discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct JoinNotify {
    pub discussion: Discussion,
    pub name: Name,
}

impl JoinNotify {
    pub fn new(d: &Discussion, s: &Session) -> Self {
        JoinNotify { discussion: d.clone(), name: s.name() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has joined discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct QuitNotify {
    pub discussion: Discussion,
    pub name: Name,
}

impl QuitNotify {
    pub fn new(d: &Discussion, s: &Session) -> Self {
        QuitNotify { discussion: d.clone(), name: s.name() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has quit discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PublicNotify {
    pub discussion: Discussion,
    pub name: Name,
}

impl PublicNotify {
    pub fn new(d: &Discussion, s: &Session) -> Self {
        PublicNotify { discussion: d.clone(), name: s.name() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has made discussion {disc} public. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PrivateNotify {
    pub discussion: Discussion,
    pub name: Name,
}

impl PrivateNotify {
    pub fn new(d: &Discussion, s: &Session) -> Self {
        PrivateNotify { discussion: d.clone(), name: s.name() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {name} has made discussion {disc} private. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PermitNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub is_explicit: bool,
    pub public: bool, // Was discussion public at the time?
}

impl PermitNotify {
    pub fn new(d: &Discussion, s: &Session, flag: bool) -> Self {
        PermitNotify { discussion: d.clone(), name: s.name(), is_explicit: flag, public: d.is_public() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let discussion = &self.discussion;
        let name = &self.name;
        let disc = &discussion.name();
        let stamp = time.stamp();
        if self.public {
            if self.is_explicit {
                editor.output(&format!("*** {name} has repermitted you to discussion {disc}. [{stamp}] ***\n"));
            } else {
                editor.output(&format!("*** {name} has explicitly permitted you to public discussion {disc}. [{stamp}] ***\n"));
            }
        } else if self.is_explicit {
            editor.output(&format!("*** {name} has repermitted you to private discussion {disc}. [{stamp}] ***\n"));
        } else {
            editor.output(&format!("*** {name} has permitted you to private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct DepermitNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub is_explicit: bool,
    pub public: bool, // Was discussion public at the time?
    pub removed: Option<Name>,
    pub removed_session: Option<Session>, // Session removed, if any.
}

impl DepermitNotify {
    pub fn new(d: &Discussion, s: &Session, flag: bool, who: Option<&Session>) -> Self {
        DepermitNotify {
            discussion: d.clone(),
            name: s.name(),
            is_explicit: flag,
            public: d.is_public(),
            removed: who.map(|who| who.name()),
            removed_session: who.cloned(),
        }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let discussion = &self.discussion;
        let name = &self.name;
        let disc = &discussion.name();
        let stamp = time.stamp();
        if self.public {
            if let Some(removed) = &self.removed {
                if self.removed_session == editor.session() {
                    editor.output(&format!("*** {name} has depermitted and removed you from discussion {disc}. [{stamp}] ***\n"));
                } else {
                    editor.output(&format!("*** {removed} has been removed from discussion {disc}. [{stamp}] ***\n"));
                }
            } else {
                editor.output(&format!("*** {name} has depermitted you from discussion {disc}. [{stamp}] ***\n"));
            }
        } else if self.is_explicit {
            editor.output(&format!("*** {name} has explicitly depermitted you from private discussion {disc}. [{stamp}] ***\n"));
        } else if let Some(removed) = &self.removed {
            if self.removed_session == editor.session() {
                editor.output(&format!("*** {name} has depermitted and removed you from private discussion {disc}. [{stamp}] ***\n"));
            } else {
                editor.output(&format!("*** {removed} has been removed from discussion {disc}. [{stamp}] ***\n"));
            }
        } else {
            editor.output(&format!("*** {name} has depermitted you from private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct AppointNotify {
    pub discussion: Discussion,
    pub appointer: Name,
    pub appointee: Name,
    pub appointee_session: Session, // Session appointed.
}

impl AppointNotify {
    pub fn new(d: &Discussion, s1: &Session, s2: &Session) -> Self {
        AppointNotify { discussion: d.clone(), appointer: s1.name(), appointee: s2.name(), appointee_session: s2.clone() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let appointer = &self.appointer;
        let appointee = self.appointee.you(editor.session().as_ref() == Some(&self.appointee_session));
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {appointer} has appointed {appointee} as a moderator of discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct UnappointNotify {
    pub discussion: Discussion,
    pub unappointer: Name,
    pub unappointee: Name,
    pub unappointee_session: Session, // Session unappointed.
}

impl UnappointNotify {
    pub fn new(d: &Discussion, s1: &Session, s2: &Session) -> Self {
        UnappointNotify { discussion: d.clone(), unappointer: s1.name(), unappointee: s2.name(), unappointee_session: s2.clone() }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let unappointer = &self.unappointer;
        let unappointee = self.unappointee.you(editor.session().as_ref() == Some(&self.unappointee_session));
        let disc = &self.discussion.name();
        let stamp = time.stamp();
        editor.output(&format!("*** {unappointer} has unappointed {unappointee} as a moderator of discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct RenameNotify {
    pub oldname: Text,
    pub newname: Text,
}

impl RenameNotify {
    pub fn new(oldstr: &str, newstr: &str) -> Self {
        RenameNotify { oldname: Text::new(oldstr), newname: Text::new(newstr) }
    }

    pub fn output(&self, time: &Timestamp, editor: &Editor) {
        let oldname = &self.oldname;
        let newname = &self.newname;
        let stamp = time.stamp();
        editor.output(&format!("*** {oldname} has renamed to {newname}. [{stamp}] ***\n"));
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<MessageType>();
    assert_send_sync_static::<Output>();
    assert_send_sync_static::<OutputKind>();
    assert_send_sync_static::<OutputClass>();
    assert_send_sync_static::<TextOutput>();
    assert_send_sync_static::<Message>();
    assert_send_sync_static::<MessageInner>();
    assert_send_sync_static::<EntryNotify>();
    assert_send_sync_static::<ExitNotify>();
    assert_send_sync_static::<TransferNotify>();
    assert_send_sync_static::<AttachNotify>();
    assert_send_sync_static::<DetachNotify>();
    assert_send_sync_static::<HereNotify>();
    assert_send_sync_static::<AwayNotify>();
    assert_send_sync_static::<BusyNotify>();
    assert_send_sync_static::<GoneNotify>();
    assert_send_sync_static::<CreateNotify>();
    assert_send_sync_static::<DestroyNotify>();
    assert_send_sync_static::<JoinNotify>();
    assert_send_sync_static::<QuitNotify>();
    assert_send_sync_static::<PublicNotify>();
    assert_send_sync_static::<PrivateNotify>();
    assert_send_sync_static::<PermitNotify>();
    assert_send_sync_static::<DepermitNotify>();
    assert_send_sync_static::<AppointNotify>();
    assert_send_sync_static::<UnappointNotify>();
    assert_send_sync_static::<RenameNotify>();
};
