// -*- Rust -*-
//
// Output and derived classes, interfaces and implementations.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

use crate::discussion::Discussion;
use crate::name::Name;
use crate::sendlist::Sendlist;
use crate::session::Session;
use crate::telnet::Telnet;
use crate::text::Text;
use crate::timestamp::Timestamp;
use std::sync::Arc;

// Types of Output subclasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputType {
    UnknownOutput,
    TextOutput,
    PublicMessage,
    PrivateMessage,
    EntryOutput,
    ExitOutput,
    TransferOutput,
    AttachOutput,
    DetachOutput,
    HereOutput,
    AwayOutput,
    BusyOutput,
    GoneOutput,
    CreateOutput,
    DestroyOutput,
    JoinOutput,
    QuitOutput,
    PublicOutput,
    PrivateOutput,
    PermitOutput,
    DepermitOutput,
    AppointOutput,
    UnappointOutput,
    RenameOutput,
}

// Classifications of Output subclasses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputClass {
    UnknownClass,
    TextClass,
    MessageClass,
    NotificationClass,
}

// Output objects, by type.
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    Text(TextOutput),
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
    pub fn output_type(&self) -> OutputType {
        match self {
            Output::Text(obj) => obj.output_type(),
            Output::Message(obj) => obj.output_type(),
            Output::EntryNotify(obj) => obj.output_type(),
            Output::ExitNotify(obj) => obj.output_type(),
            Output::TransferNotify(obj) => obj.output_type(),
            Output::AttachNotify(obj) => obj.output_type(),
            Output::DetachNotify(obj) => obj.output_type(),
            Output::HereNotify(obj) => obj.output_type(),
            Output::AwayNotify(obj) => obj.output_type(),
            Output::BusyNotify(obj) => obj.output_type(),
            Output::GoneNotify(obj) => obj.output_type(),
            Output::CreateNotify(obj) => obj.output_type(),
            Output::DestroyNotify(obj) => obj.output_type(),
            Output::JoinNotify(obj) => obj.output_type(),
            Output::QuitNotify(obj) => obj.output_type(),
            Output::PublicNotify(obj) => obj.output_type(),
            Output::PrivateNotify(obj) => obj.output_type(),
            Output::PermitNotify(obj) => obj.output_type(),
            Output::DepermitNotify(obj) => obj.output_type(),
            Output::AppointNotify(obj) => obj.output_type(),
            Output::UnappointNotify(obj) => obj.output_type(),
            Output::RenameNotify(obj) => obj.output_type(),
        }
    }

    pub fn output_class(&self) -> OutputClass {
        match self {
            Output::Text(obj) => obj.output_class(),
            Output::Message(obj) => obj.output_class(),
            Output::EntryNotify(obj) => obj.output_class(),
            Output::ExitNotify(obj) => obj.output_class(),
            Output::TransferNotify(obj) => obj.output_class(),
            Output::AttachNotify(obj) => obj.output_class(),
            Output::DetachNotify(obj) => obj.output_class(),
            Output::HereNotify(obj) => obj.output_class(),
            Output::AwayNotify(obj) => obj.output_class(),
            Output::BusyNotify(obj) => obj.output_class(),
            Output::GoneNotify(obj) => obj.output_class(),
            Output::CreateNotify(obj) => obj.output_class(),
            Output::DestroyNotify(obj) => obj.output_class(),
            Output::JoinNotify(obj) => obj.output_class(),
            Output::QuitNotify(obj) => obj.output_class(),
            Output::PublicNotify(obj) => obj.output_class(),
            Output::PrivateNotify(obj) => obj.output_class(),
            Output::PermitNotify(obj) => obj.output_class(),
            Output::DepermitNotify(obj) => obj.output_class(),
            Output::AppointNotify(obj) => obj.output_class(),
            Output::UnappointNotify(obj) => obj.output_class(),
            Output::RenameNotify(obj) => obj.output_class(),
        }
    }

    pub fn time(&self) -> Timestamp {
        match self {
            Output::Text(obj) => obj.time(),
            Output::Message(obj) => obj.time(),
            Output::EntryNotify(obj) => obj.time(),
            Output::ExitNotify(obj) => obj.time(),
            Output::TransferNotify(obj) => obj.time(),
            Output::AttachNotify(obj) => obj.time(),
            Output::DetachNotify(obj) => obj.time(),
            Output::HereNotify(obj) => obj.time(),
            Output::AwayNotify(obj) => obj.time(),
            Output::BusyNotify(obj) => obj.time(),
            Output::GoneNotify(obj) => obj.time(),
            Output::CreateNotify(obj) => obj.time(),
            Output::DestroyNotify(obj) => obj.time(),
            Output::JoinNotify(obj) => obj.time(),
            Output::QuitNotify(obj) => obj.time(),
            Output::PublicNotify(obj) => obj.time(),
            Output::PrivateNotify(obj) => obj.time(),
            Output::PermitNotify(obj) => obj.time(),
            Output::DepermitNotify(obj) => obj.time(),
            Output::AppointNotify(obj) => obj.time(),
            Output::UnappointNotify(obj) => obj.time(),
            Output::RenameNotify(obj) => obj.time(),
        }
    }

    pub fn output(&self, telnet: &Telnet) {
        match self {
            Output::Text(obj) => obj.output(telnet),
            Output::Message(obj) => obj.output(telnet),
            Output::EntryNotify(obj) => obj.output(telnet),
            Output::ExitNotify(obj) => obj.output(telnet),
            Output::TransferNotify(obj) => obj.output(telnet),
            Output::AttachNotify(obj) => obj.output(telnet),
            Output::DetachNotify(obj) => obj.output(telnet),
            Output::HereNotify(obj) => obj.output(telnet),
            Output::AwayNotify(obj) => obj.output(telnet),
            Output::BusyNotify(obj) => obj.output(telnet),
            Output::GoneNotify(obj) => obj.output(telnet),
            Output::CreateNotify(obj) => obj.output(telnet),
            Output::DestroyNotify(obj) => obj.output(telnet),
            Output::JoinNotify(obj) => obj.output(telnet),
            Output::QuitNotify(obj) => obj.output(telnet),
            Output::PublicNotify(obj) => obj.output(telnet),
            Output::PrivateNotify(obj) => obj.output(telnet),
            Output::PermitNotify(obj) => obj.output(telnet),
            Output::DepermitNotify(obj) => obj.output(telnet),
            Output::AppointNotify(obj) => obj.output(telnet),
            Output::UnappointNotify(obj) => obj.output(telnet),
            Output::RenameNotify(obj) => obj.output(telnet),
        }
    }
}

// From implementations for easy conversion
impl From<TextOutput> for Output {
    fn from(obj: TextOutput) -> Self {
        Output::Text(obj)
    }
}

impl From<Message> for Output {
    fn from(obj: Message) -> Self {
        Output::Message(obj)
    }
}

impl From<EntryNotify> for Output {
    fn from(obj: EntryNotify) -> Self {
        Output::EntryNotify(obj)
    }
}

impl From<ExitNotify> for Output {
    fn from(obj: ExitNotify) -> Self {
        Output::ExitNotify(obj)
    }
}

impl From<TransferNotify> for Output {
    fn from(obj: TransferNotify) -> Self {
        Output::TransferNotify(obj)
    }
}

impl From<AttachNotify> for Output {
    fn from(obj: AttachNotify) -> Self {
        Output::AttachNotify(obj)
    }
}

impl From<DetachNotify> for Output {
    fn from(obj: DetachNotify) -> Self {
        Output::DetachNotify(obj)
    }
}

impl From<HereNotify> for Output {
    fn from(obj: HereNotify) -> Self {
        Output::HereNotify(obj)
    }
}

impl From<AwayNotify> for Output {
    fn from(obj: AwayNotify) -> Self {
        Output::AwayNotify(obj)
    }
}

impl From<BusyNotify> for Output {
    fn from(obj: BusyNotify) -> Self {
        Output::BusyNotify(obj)
    }
}

impl From<GoneNotify> for Output {
    fn from(obj: GoneNotify) -> Self {
        Output::GoneNotify(obj)
    }
}

impl From<CreateNotify> for Output {
    fn from(obj: CreateNotify) -> Self {
        Output::CreateNotify(obj)
    }
}

impl From<DestroyNotify> for Output {
    fn from(obj: DestroyNotify) -> Self {
        Output::DestroyNotify(obj)
    }
}

impl From<JoinNotify> for Output {
    fn from(obj: JoinNotify) -> Self {
        Output::JoinNotify(obj)
    }
}

impl From<QuitNotify> for Output {
    fn from(obj: QuitNotify) -> Self {
        Output::QuitNotify(obj)
    }
}

impl From<PublicNotify> for Output {
    fn from(obj: PublicNotify) -> Self {
        Output::PublicNotify(obj)
    }
}

impl From<PrivateNotify> for Output {
    fn from(obj: PrivateNotify) -> Self {
        Output::PrivateNotify(obj)
    }
}

impl From<PermitNotify> for Output {
    fn from(obj: PermitNotify) -> Self {
        Output::PermitNotify(obj)
    }
}

impl From<DepermitNotify> for Output {
    fn from(obj: DepermitNotify) -> Self {
        Output::DepermitNotify(obj)
    }
}

impl From<AppointNotify> for Output {
    fn from(obj: AppointNotify) -> Self {
        Output::AppointNotify(obj)
    }
}

impl From<UnappointNotify> for Output {
    fn from(obj: UnappointNotify) -> Self {
        Output::UnappointNotify(obj)
    }
}

impl From<RenameNotify> for Output {
    fn from(obj: RenameNotify) -> Self {
        Output::RenameNotify(obj)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TextOutput {
    pub text: Text,
    pub time: Timestamp,
}

impl TextOutput {
    pub fn new(text: impl Into<Text>) -> Self {
        TextOutput { text: text.into(), time: Timestamp::new(0) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::TextOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::TextClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        telnet.output(&self.text);
    }
}

// Message handle.  (This is cheap to clone; all clones refer to the same message.)
#[derive(Debug, Clone, PartialEq)]
pub struct Message(pub Arc<MessageInner>);

#[derive(Debug, PartialEq)]
pub struct MessageInner {
    pub output_type: OutputType,
    pub from: Name,
    pub to: Arc<Sendlist>,
    pub text: Text,
    pub time: Timestamp,
}

impl Message {
    pub fn new(output_type: OutputType, sender: Name, dest: Arc<Sendlist>, msg: impl Into<Text>) -> Self {
        let inner = MessageInner { output_type, from: sender, to: dest, text: msg.into(), time: Timestamp::new(0) };
        Message(Arc::new(inner))
    }

    pub fn output_type(&self) -> OutputType {
        self.0.output_type
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::MessageClass
    }

    pub fn time(&self) -> Timestamp {
        self.0.time
    }

    pub fn text(&self) -> &Text {
        &self.0.text
    }

    pub fn to(&self) -> &Arc<Sendlist> {
        &self.0.to
    }

    pub fn output(&self, telnet: &Telnet) {
        telnet.print_message(self.0.output_type, self.0.time, &self.0.from, &self.0.to, &self.0.text);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntryNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl EntryNotify {
    pub fn new(who: Name, when: i64) -> Self {
        EntryNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::EntryOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has entered Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExitNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl ExitNotify {
    pub fn new(who: Name, when: i64) -> Self {
        ExitNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::ExitOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has left Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TransferNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl TransferNotify {
    pub fn new(who: Name, when: i64) -> Self {
        TransferNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::TransferOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has transferred to new connection. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttachNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl AttachNotify {
    pub fn new(who: Name, when: i64) -> Self {
        AttachNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::AttachOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} is now attached. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DetachNotify {
    pub name: Name,
    pub intentional: bool,
    pub time: Timestamp,
}

impl DetachNotify {
    pub fn new(who: Name, i: bool, when: i64) -> Self {
        DetachNotify { name: who, intentional: i, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::DetachOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        let intentionally = if self.intentional { "intentionally" } else { "accidentally" };
        telnet.output(&format!("*** {name} has {intentionally} detached. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HereNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl HereNotify {
    pub fn new(who: Name, when: i64) -> Self {
        HereNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::HereOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} is now here. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AwayNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl AwayNotify {
    pub fn new(who: Name, when: i64) -> Self {
        AwayNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::AwayOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} is now away. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BusyNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl BusyNotify {
    pub fn new(who: Name, when: i64) -> Self {
        BusyNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::BusyOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} is now busy. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GoneNotify {
    pub name: Name,
    pub time: Timestamp,
}

impl GoneNotify {
    pub fn new(who: Name, when: i64) -> Self {
        GoneNotify { name: who, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::GoneOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} is now gone. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateNotify {
    pub discussion: Discussion,
    pub public: bool, // Was discussion public at the time?
    pub time: Timestamp,
}

impl CreateNotify {
    pub fn new(d: Discussion, when: i64) -> Self {
        let public = d.is_public();
        CreateNotify { discussion: d, public, time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::CreateOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let Some(creator) = &discussion.creator() else { return };
        let disc = &discussion.name();
        let title = &discussion.title();
        let stamp = self.time.stamp();
        if self.public {
            telnet.output(&format!("*** {creator} has created discussion {disc}, \"{title}\". [{stamp}] ***\n"));
        } else {
            telnet.output(&format!("*** {creator} has created private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DestroyNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub time: Timestamp,
}

impl DestroyNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Self {
        DestroyNotify { discussion: d.clone(), name: s.name(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::DestroyOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has destroyed discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JoinNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub time: Timestamp,
}

impl JoinNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Self {
        JoinNotify { discussion: d.clone(), name: s.name(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::JoinOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has joined discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuitNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub time: Timestamp,
}

impl QuitNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Self {
        QuitNotify { discussion: d.clone(), name: s.name(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::QuitOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has quit discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PublicNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub time: Timestamp,
}

impl PublicNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Self {
        PublicNotify { discussion: d.clone(), name: s.name(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::PublicOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has made discussion {disc} public. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PrivateNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub time: Timestamp,
}

impl PrivateNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Self {
        PrivateNotify { discussion: d.clone(), name: s.name(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::PrivateOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {name} has made discussion {disc} private. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermitNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub is_explicit: bool,
    pub public: bool, // Was discussion public at the time?
    pub time: Timestamp,
}

impl PermitNotify {
    pub fn new(d: &Discussion, s: &Session, flag: bool, when: i64) -> Self {
        PermitNotify { discussion: d.clone(), name: s.name(), is_explicit: flag, public: d.is_public(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::PermitOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let name = &self.name;
        let disc = &discussion.name();
        let stamp = self.time.stamp();
        if self.public {
            if self.is_explicit {
                telnet.output(&format!("*** {name} has repermitted you to discussion {disc}. [{stamp}] ***\n"));
            } else {
                telnet.output(&format!("*** {name} has explicitly permitted you to public discussion {disc}. [{stamp}] ***\n"));
            }
        } else if self.is_explicit {
            telnet.output(&format!("*** {name} has repermitted you to private discussion {disc}. [{stamp}] ***\n"));
        } else {
            telnet.output(&format!("*** {name} has permitted you to private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DepermitNotify {
    pub discussion: Discussion,
    pub name: Name,
    pub is_explicit: bool,
    pub public: bool, // Was discussion public at the time?
    pub removed: Option<Name>,
    pub removed_session: Option<Session>, // Session removed, if any.
    pub time: Timestamp,
}

impl DepermitNotify {
    pub fn new(d: &Discussion, s: &Session, flag: bool, who: Option<&Session>, when: i64) -> Self {
        DepermitNotify {
            discussion: d.clone(),
            name: s.name(),
            is_explicit: flag,
            public: d.is_public(),
            removed: who.map(|who| who.name()),
            removed_session: who.cloned(),
            time: Timestamp::new(when),
        }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::DepermitOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let name = &self.name;
        let disc = &discussion.name();
        let stamp = self.time.stamp();
        if self.public {
            if let Some(removed) = &self.removed {
                if self.removed_session == telnet.session() {
                    telnet.output(&format!("*** {name} has depermitted and removed you from discussion {disc}. [{stamp}] ***\n"));
                } else {
                    telnet.output(&format!("*** {removed} has been removed from discussion {disc}. [{stamp}] ***\n"));
                }
            } else {
                telnet.output(&format!("*** {name} has depermitted you from discussion {disc}. [{stamp}] ***\n"));
            }
        } else if self.is_explicit {
            telnet.output(&format!("*** {name} has explicitly depermitted you from private discussion {disc}. [{stamp}] ***\n"));
        } else if let Some(removed) = &self.removed {
            if self.removed_session == telnet.session() {
                telnet.output(&format!("*** {name} has depermitted and removed you from private discussion {disc}. [{stamp}] ***\n"));
            } else {
                telnet.output(&format!("*** {removed} has been removed from discussion {disc}. [{stamp}] ***\n"));
            }
        } else {
            telnet.output(&format!("*** {name} has depermitted you from private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AppointNotify {
    pub discussion: Discussion,
    pub appointer: Name,
    pub appointee: Name,
    pub appointee_session: Session, // Session appointed.
    pub time: Timestamp,
}

impl AppointNotify {
    pub fn new(d: &Discussion, s1: &Session, s2: &Session, when: i64) -> Self {
        AppointNotify { discussion: d.clone(), appointer: s1.name(), appointee: s2.name(), appointee_session: s2.clone(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::AppointOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let appointer = &self.appointer;
        let appointee = self.appointee.you(telnet.session().as_ref() == Some(&self.appointee_session));
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {appointer} has appointed {appointee} as a moderator of discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct UnappointNotify {
    pub discussion: Discussion,
    pub unappointer: Name,
    pub unappointee: Name,
    pub unappointee_session: Session, // Session unappointed.
    pub time: Timestamp,
}

impl UnappointNotify {
    pub fn new(d: &Discussion, s1: &Session, s2: &Session, when: i64) -> Self {
        UnappointNotify { discussion: d.clone(), unappointer: s1.name(), unappointee: s2.name(), unappointee_session: s2.clone(), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::UnappointOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let unappointer = &self.unappointer;
        let unappointee = self.unappointee.you(telnet.session().as_ref() == Some(&self.unappointee_session));
        let disc = &self.discussion.name();
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {unappointer} has unappointed {unappointee} as a moderator of discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RenameNotify {
    pub oldname: Text,
    pub newname: Text,
    pub time: Timestamp,
}

impl RenameNotify {
    pub fn new(oldstr: &str, newstr: &str, when: i64) -> Self {
        RenameNotify { oldname: Text::new(oldstr), newname: Text::new(newstr), time: Timestamp::new(when) }
    }

    pub fn output_type(&self) -> OutputType {
        OutputType::RenameOutput
    }

    pub fn output_class(&self) -> OutputClass {
        OutputClass::NotificationClass
    }

    pub fn time(&self) -> Timestamp {
        self.time
    }

    pub fn output(&self, telnet: &Telnet) {
        let oldname = &self.oldname;
        let newname = &self.newname;
        let stamp = self.time.stamp();
        telnet.output(&format!("*** {oldname} has renamed to {newname}. [{stamp}] ***\n"));
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<OutputType>();
    assert_send_sync_static::<Output>();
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
