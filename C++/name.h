// -*- C++ -*-
//
// Name class interface.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// Check if previously included.
#ifndef _NAME_H
#define _NAME_H 1

class Name: public Object {
public:
   Pointer<User>    user;       // User owning this session.
   unsigned long    session_id; // ID of session this name refers to.
   boolean          reserved;   // Is this one of the user's reserved names?
   String           name;       // Current name (pseudo) for this session.
   String           blurb;      // Current blurb for this session.

   // constructor
   Name(Session *s, String &n, String &b);

   // Check if this name refers to the same session as the given session
   // (regardless of renaming), or to another session of the same user under
   // the same reserved name.
   boolean Matches(Session *s);
};

#endif // name.h
