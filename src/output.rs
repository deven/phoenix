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
pub struct Text {
    base: OutputBase,
    text: String,
}

impl Text {
    pub fn new(buf: String) -> Arc<Self> {
        Arc::new(Text { base: OutputBase::new(OutputType::TextOutput, OutputClass::TextClass, 0), text: buf })
    }
}

impl OutputObj for Text {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        telnet.output(&self.text);
    }
}

#[derive(Debug)]
pub struct Message {
    base: OutputBase,
    pub from: Arc<Name>,
    pub to: Arc<Sendlist>,
    pub text: String,
}

impl Message {
    pub fn new(output_type: OutputType, sender: Arc<Name>, dest: Arc<Sendlist>, msg: &str) -> Arc<Self> {
        Arc::new(Message { base: OutputBase::new(output_type, OutputClass::MessageClass, 0), from: sender, to: dest, text: msg.to_string() })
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
    base: OutputBase,
    name: Arc<Name>,
}

impl EntryNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(EntryNotify { base: OutputBase::new(OutputType::EntryOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for EntryNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has entered Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct ExitNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl ExitNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(ExitNotify { base: OutputBase::new(OutputType::ExitOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for ExitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has left Phoenix! [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct TransferNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl TransferNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(TransferNotify { base: OutputBase::new(OutputType::TransferOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for TransferNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has transferred to new connection. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct AttachNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl AttachNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(AttachNotify { base: OutputBase::new(OutputType::AttachOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for AttachNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} is now attached. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct DetachNotify {
    base: OutputBase,
    name: Arc<Name>,
    intentional: bool,
}

impl DetachNotify {
    pub fn new(who: Arc<Name>, i: bool, when: i64) -> Arc<Self> {
        Arc::new(DetachNotify { base: OutputBase::new(OutputType::DetachOutput, OutputClass::NotificationClass, when), name: who, intentional: i })
    }
}

impl OutputObj for DetachNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        if self.intentional {
            telnet.print(format_args!("*** {name}{blurb} has intentionally detached. [{stamp}] ***\n"));
        } else {
            telnet.print(format_args!("*** {name}{blurb} has accidentally detached. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct HereNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl HereNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(HereNotify { base: OutputBase::new(OutputType::HereOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for HereNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} is now here. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct AwayNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl AwayNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(AwayNotify { base: OutputBase::new(OutputType::AwayOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for AwayNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} is now away. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct BusyNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl BusyNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(BusyNotify { base: OutputBase::new(OutputType::BusyOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for BusyNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} is now busy. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct GoneNotify {
    base: OutputBase,
    name: Arc<Name>,
}

impl GoneNotify {
    pub fn new(who: Arc<Name>, when: i64) -> Arc<Self> {
        Arc::new(GoneNotify { base: OutputBase::new(OutputType::GoneOutput, OutputClass::NotificationClass, when), name: who })
    }
}

impl OutputObj for GoneNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} is now gone. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct CreateNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    public: bool, // Was discussion public at the time?
}

impl CreateNotify {
    pub fn new(d: Arc<Discussion>, when: i64) -> Arc<Self> {
        let public = d.public.load();
        Arc::new(CreateNotify { base: OutputBase::new(OutputType::CreateOutput, OutputClass::NotificationClass, when), discussion: d, public })
    }
}

impl OutputObj for CreateNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let Some(creator) = &discussion.creator else { return };
        let name = &creator.name;
        let blurb = &creator.blurb;
        let disc = &discussion.name;
        let title = &discussion.title;
        let stamp = self.base.time.stamp();
        if self.public {
            telnet.print(format_args!("*** {name}{blurb} has created discussion {disc}, \"{title}\". [{stamp}] ***\n"));
        } else {
            telnet.print(format_args!("*** {name}{blurb} has created private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct DestroyNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
}

impl DestroyNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(DestroyNotify {
            base: OutputBase::new(OutputType::DestroyOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name_obj(),
        })
    }
}

impl OutputObj for DestroyNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has destroyed discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct JoinNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
}

impl JoinNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(JoinNotify { base: OutputBase::new(OutputType::JoinOutput, OutputClass::NotificationClass, when), discussion: d.clone(), name: s.name_obj() })
    }
}

impl OutputObj for JoinNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has joined discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct QuitNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
}

impl QuitNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(QuitNotify { base: OutputBase::new(OutputType::QuitOutput, OutputClass::NotificationClass, when), discussion: d.clone(), name: s.name_obj() })
    }
}

impl OutputObj for QuitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has quit discussion {disc}. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PublicNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
}

impl PublicNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(PublicNotify {
            base: OutputBase::new(OutputType::PublicOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name_obj(),
        })
    }
}

impl OutputObj for PublicNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has made discussion {disc} public. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PrivateNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
}

impl PrivateNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, when: i64) -> Arc<Self> {
        Arc::new(PrivateNotify {
            base: OutputBase::new(OutputType::PrivateOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name_obj(),
        })
    }
}

impl OutputObj for PrivateNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        telnet.print(format_args!("*** {name}{blurb} has made discussion {disc} private. [{stamp}] ***\n"));
    }
}

#[derive(Debug)]
pub struct PermitNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
    is_explicit: bool,
    public: bool, // Was discussion public at the time?
}

impl PermitNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, flag: bool, when: i64) -> Arc<Self> {
        Arc::new(PermitNotify {
            base: OutputBase::new(OutputType::PermitOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name_obj(),
            is_explicit: flag,
            public: d.public.load(),
        })
    }
}

impl OutputObj for PermitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &discussion.name;
        let stamp = self.base.time.stamp();
        if self.public {
            if self.is_explicit {
                telnet.print(format_args!("*** {name}{blurb} has repermitted you to discussion {disc}. [{stamp}] ***\n"));
            } else {
                telnet.print(format_args!("*** {name}{blurb} has explicitly permitted you to public discussion {disc}. [{stamp}] ***\n"));
            }
        } else if self.is_explicit {
            telnet.print(format_args!("*** {name}{blurb} has repermitted you to private discussion {disc}. [{stamp}] ***\n"));
        } else {
            telnet.print(format_args!("*** {name}{blurb} has permitted you to private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct DepermitNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    name: Arc<Name>,
    is_explicit: bool,
    public: bool, // Was discussion public at the time?
    removed: Option<Arc<Name>>,
    removed_session: Option<usize>, // ID of session removed, if any.
}

impl DepermitNotify {
    pub fn new(d: &Arc<Discussion>, s: &Session, flag: bool, who: Option<&Session>, when: i64) -> Arc<Self> {
        Arc::new(DepermitNotify {
            base: OutputBase::new(OutputType::DepermitOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            name: s.name_obj(),
            is_explicit: flag,
            public: d.public.load(),
            removed: who.map(|who| who.name_obj()),
            removed_session: who.map(|who| who.id),
        })
    }
}

impl OutputObj for DepermitNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let discussion = &self.discussion;
        let name = &self.name.name;
        let blurb = &self.name.blurb;
        let disc = &discussion.name;
        let stamp = self.base.time.stamp();
        if self.public {
            if let Some(removed) = &self.removed {
                let removed_name = &removed.name;
                let removed_blurb = &removed.blurb;
                if telnet.session_id() == self.removed_session {
                    telnet.print(format_args!("*** {name}{blurb} has depermitted and removed you from discussion {disc}. [{stamp}] ***\n"));
                } else {
                    telnet.print(format_args!("*** {removed_name}{removed_blurb} has been removed from discussion {disc}. [{stamp}] ***\n"));
                }
            } else {
                telnet.print(format_args!("*** {name}{blurb} has depermitted you from discussion {disc}. [{stamp}] ***\n"));
            }
        } else if self.is_explicit {
            telnet.print(format_args!("*** {name}{blurb} has explicitly depermitted you from private discussion {disc}. [{stamp}] ***\n"));
        } else if let Some(removed) = &self.removed {
            let removed_name = &removed.name;
            let removed_blurb = &removed.blurb;
            if telnet.session_id() == self.removed_session {
                telnet.print(format_args!("*** {name}{blurb} has depermitted and removed you from private discussion {disc}. [{stamp}] ***\n"));
            } else {
                telnet.print(format_args!("*** {removed_name}{removed_blurb} has been removed from discussion {disc}. [{stamp}] ***\n"));
            }
        } else {
            telnet.print(format_args!("*** {name}{blurb} has depermitted you from private discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct AppointNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    appointer: Arc<Name>,
    appointee: Arc<Name>,
    appointee_session: usize, // ID of session appointed.
}

impl AppointNotify {
    pub fn new(d: &Arc<Discussion>, s1: &Session, s2: &Session, when: i64) -> Arc<Self> {
        Arc::new(AppointNotify {
            base: OutputBase::new(OutputType::AppointOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            appointer: s1.name_obj(),
            appointee: s2.name_obj(),
            appointee_session: s2.id,
        })
    }
}

impl OutputObj for AppointNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let appointer_name = &self.appointer.name;
        let appointer_blurb = &self.appointer.blurb;
        let appointee_name = &self.appointee.name;
        let appointee_blurb = &self.appointee.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        if telnet.session_id() == Some(self.appointee_session) {
            telnet.print(format_args!("*** {appointer_name}{appointer_blurb} has appointed you as a moderator of discussion {disc}. [{stamp}] ***\n"));
        } else {
            telnet.print(format_args!(
                "*** {appointer_name}{appointer_blurb} has appointed {appointee_name}{appointee_blurb} as a moderator of discussion {disc}. [{stamp}] ***\n"
            ));
        }
    }
}

#[derive(Debug)]
pub struct UnappointNotify {
    base: OutputBase,
    discussion: Arc<Discussion>,
    unappointer: Arc<Name>,
    unappointee: Arc<Name>,
    unappointee_session: usize, // ID of session unappointed.
}

impl UnappointNotify {
    pub fn new(d: &Arc<Discussion>, s1: &Session, s2: &Session, when: i64) -> Arc<Self> {
        Arc::new(UnappointNotify {
            base: OutputBase::new(OutputType::UnappointOutput, OutputClass::NotificationClass, when),
            discussion: d.clone(),
            unappointer: s1.name_obj(),
            unappointee: s2.name_obj(),
            unappointee_session: s2.id,
        })
    }
}

impl OutputObj for UnappointNotify {
    fn base(&self) -> &OutputBase {
        &self.base
    }

    fn output(&self, telnet: &Telnet) {
        let unappointer_name = &self.unappointer.name;
        let unappointer_blurb = &self.unappointer.blurb;
        let unappointee_name = &self.unappointee.name;
        let unappointee_blurb = &self.unappointee.blurb;
        let disc = &self.discussion.name;
        let stamp = self.base.time.stamp();
        if telnet.session_id() == Some(self.unappointee_session) {
            telnet.print(format_args!("*** {unappointer_name}{unappointer_blurb} has unappointed you as a moderator of discussion {disc}. [{stamp}] ***\n"));
        } else {
            telnet.print(format_args!("*** {unappointer_name}{unappointer_blurb} has unappointed {unappointee_name}{unappointee_blurb} as a moderator of discussion {disc}. [{stamp}] ***\n"));
        }
    }
}

#[derive(Debug)]
pub struct RenameNotify {
    base: OutputBase,
    oldname: String,
    newname: String,
}

impl RenameNotify {
    pub fn new(oldstr: &str, newstr: &str, when: i64) -> Arc<Self> {
        Arc::new(RenameNotify {
            base: OutputBase::new(OutputType::RenameOutput, OutputClass::NotificationClass, when),
            oldname: oldstr.to_string(),
            newname: newstr.to_string(),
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
        telnet.print(format_args!("*** {oldname} has renamed to {newname}. [{stamp}] ***\n"));
    }
}
