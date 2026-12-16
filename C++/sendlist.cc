// -*- C++ -*-
//
// Sendlist class implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#include "phoenix.h"

// Convert a typed sendlist to internal form, handling backslashes, quotes,
// underscores and commas.
void ParseSendlist(const char *args, String &slist)
{
   const char *p;

   for (p = args; *p; p++) {
      switch (*p) {
      case Backslash:
         if (p[1]) p++;
         slist.append(*p);
         break;
      case Quote:
         while (*++p) {
            if (*p == Quote) {
               break;
            } else if (*p == Backslash) {
               if (!*++p) break;
               slist.append(*p);
            } else {
               slist.append(*p);
            }
         }
         if (!*p) p--;       // Don't skip past the end of an unterminated
         break;              // quote.
      case Underscore:
         slist.append(UnquotedUnderscore);
         break;
      case Comma:
         slist.append(Separator);
         break;
      default:
         slist.append(*p);
         break;
      }
   }
}

Sendlist::Sendlist(Session &session, char *sendlist, boolean multi,
                   boolean do_sessions, boolean do_discussions)
{
   set(session, sendlist, multi, do_sessions, do_discussions);
}

Sendlist &Sendlist::set(Session &sender, char *sendlist, boolean multi,
                        boolean do_sessions, boolean do_discussions)
{
   Session        *session    = NULL;
   Discussion     *discussion = NULL;
   Set<Session>    sessionmatches;
   Set<Discussion> discussionmatches;
   List<StringObj> nonmatches;
   char           *start, *end;
   char           *separator;
   char            saved;

   if (typed == sendlist) return *this; // Return if sendlist unchanged.

   errors = "";                 // Otherwise, reinitialize.
   typed  = sendlist;
   sessions.Reset();
   discussions.Reset();

   if (!sendlist) return *this; // Return if new sendlist is empty.

   start = sendlist;
   do {                         // Loop for each sendlist component.
      sessionmatches.Reset();
      discussionmatches.Reset();
      separator = strchr(start, Separator);
      if (separator) *separator = 0;

      // Ignore whitespace around names, and skip empty names.
      while (*start && isspace(*start)) start++;
      end = start + strlen(start);
      while (end > start && isspace(end[-1])) end--;
      saved = *end;
      *end  = 0;

      if (!*start) {
         // Skip empty name.
      } else if (sender.FindSendable(start, session, sessionmatches, discussion,
                              discussionmatches, boolean(!multi), false,
                              boolean(do_sessions), boolean(do_discussions))) {
         if (session) sessions.Add(session);
         if (discussion) discussions.Add(discussion);
      } else {
         String tmp(start);
         for (char *p = tmp; *p; p++) {
            if (*((unsigned char *) p) == UnquotedUnderscore) {
               *p = Underscore;
            }
         }

         if (sessionmatches.Count()) {
            SetIter<Session> session(sessionmatches);

            if (multi) {
               while (++session) sessions.Add((Session *) session);
            } else {
               errors.sprintf("%s\"%s\" matches %d name%s: ", ~errors, ~tmp,
                              sessionmatches.Count(),
                              sessionmatches.Count() == 1 ? "" : "s");
               errors.append((++session)->name);
               while (++session) {
                  errors.append(", ");
                  errors.append(session->name);
               }
               if (discussionmatches.Count()) {
                  errors.append("; ");
               } else {
                  errors.append(".\n");
               }
            }
         }
         if (discussionmatches.Count()) {
            SetIter<Discussion> discussion(discussionmatches);

            if (multi) {
               while (++discussion) discussions.Add((Discussion *) discussion);
            } else {
               if (!sessionmatches.Count()) {
                  errors.sprintf("%s\"%s\" matches ", ~errors, ~tmp);
               }
               errors.sprintf("%s%d discussion%s: ", ~errors,
                              discussionmatches.Count(),
                              discussionmatches.Count() == 1 ? "" : "s");
               errors.append((++discussion)->name);
               while (++discussion) {
                  errors.append(", ");
                  errors.append(discussion->name);
               }
               errors.append(".\n");
            }
         }
         if (!sessionmatches.Count() && !discussionmatches.Count()) {
            ListIter<StringObj> nonmatch(nonmatches);
            while (++nonmatch) {
               if (tmp == *nonmatch) break;
            }
            if (!nonmatch) nonmatches.AddTail(new StringObj(tmp));
         }
      }
      *end = saved;
      if (separator) {
         *separator = Separator;
         start      = separator + 1;
      }
   } while (separator);

   if (nonmatches.Count()) {
      ListIter<StringObj> nonmatch(nonmatches);
      int left = nonmatches.Count();

      errors.append("No names matched \"");
      errors.append(*++nonmatch);
      while (--left > 1 && ++nonmatch) {
         errors.append("\", \"");
         errors.append(*nonmatch);
      }
      if (left) {
         errors.append("\" or \"");
         errors.append(*++nonmatch);
      }
      errors.append("\".\n");
   }

   return *this;
}

// Enqueues message to sendlist, returns count of recipients.
int Sendlist::Expand(Set<Session> &who, Session *sender)
{
   who.Reset();

   SetIter<Session> session(sessions);
   while (++session) who.Add((Session *) session);

   SetIter<Discussion> discussion(discussions);
   while (++discussion) {
      session = discussion->members;
      while (++session) if (session != sender) who.Add((Session *) session);
   }

   return who.Count();
}

// Return a copy of the sendlist without any sessions that have signed off,
// discussions that have been destroyed, or discussions that the sender is no
// longer a member of, since the sendlist was created, which are described in
// "departed", or NULL if there are none.  (The sendlist itself is not
// modified, since it may be shared with queued messages.)
Sendlist *Sendlist::WithoutDeparted(Session *sender, String &departed)
{
   Sendlist *copy = new Sendlist;
   boolean   changed = false;

   copy->errors = errors;
   copy->typed  = typed;

   SetIter<Session> session(sessions);
   while (++session) {
      if (session->SignedOn) {
         copy->sessions.Add(session);
      } else {
         departed.append(session->name);
         departed.append(" is no longer signed on.\n");
         changed = true;
      }
   }

   SetIter<Discussion> discussion(discussions);
   while (++discussion) {
      if (discussion->destroyed) {
         departed.append("Discussion ");
         departed.append(discussion->name);
         departed.append(" no longer exists.\n");
         changed = true;
      } else if (!discussion->members.In(sender)) {
         departed.append("You are not a member of discussion ");
         departed.append(discussion->name);
         departed.append(".\n");
         changed = true;
      } else {
         copy->discussions.Add(discussion);
      }
   }

   if (changed) return copy;
   delete copy;
   return NULL;
}
