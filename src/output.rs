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
use std::fmt::Debug;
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

// Data common to all output objects. (the OutputObj base class)
#[derive(Debug)]
pub struct OutputBase {
    pub output_type: OutputType,   // Output type.
    pub output_class: OutputClass, // Output class.
    pub time: Timestamp,           // Timestamp.
}

impl OutputBase {
    pub fn new(t: OutputType, c: OutputClass, when: i64) -> Self {
        OutputBase { output_type: t, output_class: c, time: Timestamp::new(when) }
    }
}

pub trait OutputObj: Debug + Send + Sync {
    fn base(&self) -> &OutputBase;
    fn output(&self, telnet: &Telnet);
}

#[derive(Debug)]
pub struct TextOutput {
    pub base: OutputBase,
    pub text: String,
}

impl TextOutput {
    pub fn new(buf: String) -> Arc<Self> {
        Arc::new(TextOutput { base: OutputBase::new(OutputType::TextOutput, OutputClass::TextClass, 0), text: buf })
    }
}

impl OutputObj for TextOutput {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        telnet.output(&self.text);
    }
}

#[derive(Debug)]
pub struct Message {
    pub base: OutputBase,
    pub from: Name,
    pub to: Arc<Sendlist>,
    pub text: Text,
}

impl Message {
    pub fn new(output_type: OutputType, sender: Name, dest: Arc<Sendlist>, msg: impl Into<Text>) -> Arc<Self> {
        Arc::new(Message { base: OutputBase::new(output_type, OutputClass::MessageClass, 0), from: sender, to: dest, text: msg.into() })
    }
}

impl OutputObj for Message {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        telnet.print_message(self.base.output_type, self.base.time, &self.from, &self.to, &self.text);
    }
}

#[derive(Debug)]
pub struct EntryNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl EntryNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(EntryNotify { base: OutputBase::new(OutputType::EntryOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for EntryNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has entered Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct ExitNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl ExitNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(ExitNotify { base: OutputBase::new(OutputType::ExitOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for ExitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has left Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct TransferNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl TransferNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(TransferNotify { base: OutputBase::new(OutputType::TransferOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for TransferNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has transferred to new connection. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct AttachNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl AttachNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(AttachNotify { base: OutputBase::new(OutputType::AttachOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for AttachNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} is now attached. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct DetachNotify {
    pub base: OutputBase,
    pub name: Name,
    pub intentional: bool,
}

impl DetachNotify {
    pub fn new(who: Name, i: bool, when: i64) -> Arc<Self> {
        Arc::new(DetachNotify { base: OutputBase::new(OutputType::DetachOutput, OutputClass::NotificationClass, when), name: who, intentional: i })
    }
}

impl OutputObj for DetachNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        if self.intentional {
            telnet.output(&format!("*** {name} has intentionally detached. [{stamp}] ***\n"));
        } else {
            telnet.output(&format!("*** {name} has accidentally detached. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct HereNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl HereNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(HereNotify { base: OutputBase::new(OutputType::HereOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for HereNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} is now here. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct AwayNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl AwayNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(AwayNotify { base: OutputBase::new(OutputType::AwayOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for AwayNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} is now away. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct BusyNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl BusyNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(BusyNotify { base: OutputBase::new(OutputType::BusyOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for BusyNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} is now busy. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct GoneNotify {
    pub base: OutputBase,
    pub name: Name,
}

impl GoneNotify {
    pub fn new(who: Name, when: i64) -> Arc<Self> {
        Arc::new(GoneNotify { base: OutputBase::new(OutputType::GoneOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for GoneNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} is now gone. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct CreateNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub public: bool, // Was discussion public at the time?
}

impl CreateNotify {
    pub fn new(d: Discussion, when: i64) -> Arc<Self> {
        let public = d.is_public();
        Arc::new(CreateNotify { base: OutputBase::new(OutputType::CreateOutput, OutputClass::NotificationClass, when), discussion: d, public })
    }
}

impl OutputObj for CreateNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let Some(creator) = &discussion.creator() else { return };
        let name = creator;
        let disc = &discussion.name();
        let title = &discussion.title();
        let stamp = self.base.time.stamp();
        if self.public {
            telnet.output(&format!("*** {name} has created discussion {disc}, \"{title}\". [{stamp}] ***\n"));
        } else {
            telnet.output(&format!("*** {name} has created private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct DestroyNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
}

impl DestroyNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(DestroyNotify {
            base: OutputBase::new(OutputType::DestroyOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name(),
        })
    }
}

impl OutputObj for DestroyNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has destroyed discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct JoinNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
}

impl JoinNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(JoinNotify { base: OutputBase::new(OutputType::JoinOutput, OutputClass::NotificationClass, when), discussion: d.clone(), name: s.name() })
    }
}

impl OutputObj for JoinNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has joined discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct QuitNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
}

impl QuitNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(QuitNotify { base: OutputBase::new(OutputType::QuitOutput, OutputClass::NotificationClass, when), discussion: d.clone(), name: s.name() })
    }
}

impl OutputObj for QuitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has quit discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PublicNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
}

impl PublicNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(PublicNotify { base: OutputBase::new(OutputType::PublicOutput, OutputClass::NotificationClass, when), discussion: d.clone(), name: s.name() })
    }
}

impl OutputObj for PublicNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has made discussion {disc} public. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PrivateNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
}

impl PrivateNotify {
    pub fn new(d: &Discussion, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(PrivateNotify {
            base: OutputBase::new(OutputType::PrivateOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name(),
        })
    }
}

impl OutputObj for PrivateNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name;
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {name} has made discussion {disc} private. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PermitNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
    pub is_explicit: bool,
    pub public: bool, // Was discussion public at the time?
}

impl PermitNotify {
    pub fn new(d: &Discussion, s: &Session, flag: bool, when: i64) -> Arc<Self> {
        Arc::new(PermitNotify {
            base: OutputBase::new(OutputType::PermitOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name(),
            is_explicit: flag,
            public: d.is_public(),
        })
    }
}

impl OutputObj for PermitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let name = &self.name;
        let disc = &discussion.name();
        let stamp = self.base.time.stamp();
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

#[derive(Debug)]
pub struct DepermitNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub name: Name,
    pub is_explicit: bool,
    pub public: bool, // Was discussion public at the time?
    pub removed: Option<Name>,
    pub removed_session: Option<Session>, // Session removed, if any.
}

impl DepermitNotify {
    pub fn new(d: &Discussion, s: &Session, flag: bool, who: Option<&Session>, when: i64) -> Arc<Self> {
        Arc::new(DepermitNotify {
            base: OutputBase::new(OutputType::DepermitOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name(),
            is_explicit: flag,
            public: d.is_public(),
            removed: who.map(|who| who.name()),
            removed_session: who.cloned(),
        })
    }
}

impl OutputObj for DepermitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let name = &self.name;
        let disc = &discussion.name();
        let stamp = self.base.time.stamp();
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

#[derive(Debug)]
pub struct AppointNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub appointer: Name,
    pub appointee: Name,
    pub appointee_session: Session, // Session appointed.
}

impl AppointNotify {
    pub fn new(d: &Discussion, s1: &Session, s2: &Session, when: i64) -> Arc<Self> {
        Arc::new(AppointNotify {
            base: OutputBase::new(OutputType::AppointOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            appointer: s1.name(),
            appointee: s2.name(),
            appointee_session: s2.clone(),
        })
    }
}

impl OutputObj for AppointNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let appointer = &self.appointer;
        let appointee = self.appointee.you(telnet.session().as_ref() == Some(&self.appointee_session));
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {appointer} has appointed {appointee} as a moderator of discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct UnappointNotify {
    pub base: OutputBase,
    pub discussion: Discussion,
    pub unappointer: Name,
    pub unappointee: Name,
    pub unappointee_session: Session, // Session unappointed.
}

impl UnappointNotify {
    pub fn new(d: &Discussion, s1: &Session, s2: &Session, when: i64) -> Arc<Self> {
        Arc::new(UnappointNotify {
            base: OutputBase::new(OutputType::UnappointOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            unappointer: s1.name(),
            unappointee: s2.name(),
            unappointee_session: s2.clone(),
        })
    }
}

impl OutputObj for UnappointNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let unappointer = &self.unappointer;
        let unappointee = self.unappointee.you(telnet.session().as_ref() == Some(&self.unappointee_session));
        let disc = &self.discussion.name();
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {unappointer} has unappointed {unappointee} as a moderator of discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct RenameNotify {
    pub base: OutputBase,
    pub oldname: Text,
    pub newname: Text,
}

impl RenameNotify {
    pub fn new(oldstr: &str, newstr: &str, when: i64) -> Arc<Self> {
        Arc::new(RenameNotify {
            base: OutputBase::new(OutputType::RenameOutput, OutputClass::NotificationClass, when),
            oldname: Text::new(oldstr),
            newname: Text::new(newstr),
        })
    }
}

impl OutputObj for RenameNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let oldname = &self.oldname;
        let newname = &self.newname;
        let stamp = self.base.time.stamp();
        telnet.output(&format!("*** {oldname} has renamed to {newname}. [{stamp}] ***\n"));
    }
}

const fn assert_send_sync_static<T: Send + Sync + 'static>() {}
const _: () = {
    assert_send_sync_static::<OutputType>();
    assert_send_sync_static::<OutputClass>();
    assert_send_sync_static::<OutputBase>();
    assert_send_sync_static::<TextOutput>();
    assert_send_sync_static::<Message>();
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
