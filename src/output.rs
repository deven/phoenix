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
        telnet.print(format_args!("*** {}{} has entered Phoenix! [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} has left Phoenix! [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} has transferred to new connection. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} is now attached. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        if self.intentional {
            telnet.print(format_args!("*** {}{} has intentionally detached. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
        } else {
            telnet.print(format_args!("*** {}{} has accidentally detached. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} is now here. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} is now away. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} is now busy. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        telnet.print(format_args!("*** {}{} is now gone. [{}] ***\n", self.name.name, self.name.blurb, self.base.time.stamp()));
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
        if self.public {
            telnet.print(format_args!(
                "*** {}{} has created discussion {}, \"{}\". [{}] ***\n",
                creator.name,
                creator.blurb,
                discussion.name,
                discussion.title,
                self.base.time.stamp()
            ));
        } else {
            telnet.print(format_args!(
                "*** {}{} has created private discussion {}. [{}] ***\n",
                creator.name,
                creator.blurb,
                discussion.name,
                self.base.time.stamp()
            ));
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
        telnet.print(format_args!(
            "*** {}{} has destroyed discussion {}. [{}] ***\n",
            self.name.name,
            self.name.blurb,
            self.discussion.name,
            self.base.time.stamp()
        ));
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
        telnet.print(format_args!(
            "*** {}{} has joined discussion {}. [{}] ***\n",
            self.name.name,
            self.name.blurb,
            self.discussion.name,
            self.base.time.stamp()
        ));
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
        telnet.print(format_args!(
            "*** {}{} has quit discussion {}. [{}] ***\n",
            self.name.name,
            self.name.blurb,
            self.discussion.name,
            self.base.time.stamp()
        ));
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
        telnet.print(format_args!(
            "*** {}{} has made discussion {} public. [{}] ***\n",
            self.name.name,
            self.name.blurb,
            self.discussion.name,
            self.base.time.stamp()
        ));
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
        telnet.print(format_args!(
            "*** {}{} has made discussion {} private. [{}] ***\n",
            self.name.name,
            self.name.blurb,
            self.discussion.name,
            self.base.time.stamp()
        ));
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
        let (name, discussion, stamp) = (&self.name, &self.discussion, self.base.time.stamp());
        if self.public {
            if self.is_explicit {
                telnet.print(format_args!("*** {}{} has repermitted you to discussion {}. [{}] ***\n", name.name, name.blurb, discussion.name, stamp));
            } else {
                telnet.print(format_args!(
                    "*** {}{} has explicitly permitted you to public discussion {}. [{}] ***\n",
                    name.name, name.blurb, discussion.name, stamp
                ));
            }
        } else if self.is_explicit {
            telnet.print(format_args!("*** {}{} has repermitted you to private discussion {}. [{}] ***\n", name.name, name.blurb, discussion.name, stamp));
        } else {
            telnet.print(format_args!("*** {}{} has permitted you to private discussion {}. [{}] ***\n", name.name, name.blurb, discussion.name, stamp));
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
        let (name, discussion, stamp) = (&self.name, &self.discussion, self.base.time.stamp());
        if self.public {
            if let Some(removed) = &self.removed {
                if telnet.session_id() == self.removed_session {
                    telnet.print(format_args!(
                        "*** {}{} has depermitted and removed you from discussion {}. [{}] ***\n",
                        name.name, name.blurb, discussion.name, stamp
                    ));
                } else {
                    telnet.print(format_args!("*** {}{} has been removed from discussion {}. [{}] ***\n", removed.name, removed.blurb, discussion.name, stamp));
                }
            } else {
                telnet.print(format_args!("*** {}{} has depermitted you from discussion {}. [{}] ***\n", name.name, name.blurb, discussion.name, stamp));
            }
        } else if self.is_explicit {
            telnet.print(format_args!(
                "*** {}{} has explicitly depermitted you from private discussion {}. [{}] ***\n",
                name.name, name.blurb, discussion.name, stamp
            ));
        } else if let Some(removed) = &self.removed {
            if telnet.session_id() == self.removed_session {
                telnet.print(format_args!(
                    "*** {}{} has depermitted and removed you from private discussion {}. [{}] ***\n",
                    name.name, name.blurb, discussion.name, stamp
                ));
            } else {
                telnet.print(format_args!("*** {}{} has been removed from discussion {}. [{}] ***\n", removed.name, removed.blurb, discussion.name, stamp));
            }
        } else {
            telnet.print(format_args!("*** {}{} has depermitted you from private discussion {}. [{}] ***\n", name.name, name.blurb, discussion.name, stamp));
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
        let (appointer, appointee, discussion, stamp) = (&self.appointer, &self.appointee, &self.discussion, self.base.time.stamp());
        if telnet.session_id() == Some(self.appointee_session) {
            telnet.print(format_args!(
                "*** {}{} has appointed you as a moderator of discussion {}. [{}] ***\n",
                appointer.name, appointer.blurb, discussion.name, stamp
            ));
        } else {
            telnet.print(format_args!(
                "*** {}{} has appointed {}{} as a moderator of discussion {}. [{}] ***\n",
                appointer.name, appointer.blurb, appointee.name, appointee.blurb, discussion.name, stamp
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
        let (unappointer, unappointee, discussion, stamp) = (&self.unappointer, &self.unappointee, &self.discussion, self.base.time.stamp());
        if telnet.session_id() == Some(self.unappointee_session) {
            telnet.print(format_args!(
                "*** {}{} has unappointed you as a moderator of discussion {}. [{}] ***\n",
                unappointer.name, unappointer.blurb, discussion.name, stamp
            ));
        } else {
            telnet.print(format_args!(
                "*** {}{} has unappointed {}{} as a moderator of discussion {}. [{}] ***\n",
                unappointer.name, unappointer.blurb, unappointee.name, unappointee.blurb, discussion.name, stamp
            ));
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
        telnet.print(format_args!("*** {} has renamed to {}. [{}] ***\n", self.oldname, self.newname, self.base.time.stamp()));
    }
}
