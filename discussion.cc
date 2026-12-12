// -*- C++ -*-
//
// Discussion class implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#include "phoenix.h"

Discussion::Discussion(Session *s, const char *Name, const char *Title, boolean ispublic) {
   name      = Name;
   title     = Title;
   Public    = ispublic;
   destroyed = false;
   if (s) {
      creator = s->name_obj;
      members.Add(s);
      moderators.Add(s->name_obj);
   }
}

Name *Discussion::Allowed(Session *session) {
   SetIter<Name> name(allowed);
   while (++name) if (name->Matches(session)) return name;
   return NULL;
}

Name *Discussion::Denied(Session *session) {
   SetIter<Name> name(denied);
   while (++name) if (name->Matches(session)) return name;
   return NULL;
}

boolean Discussion::IsCreator(Session *session) {
   return boolean(creator && creator->Matches(session));
}

Name *Discussion::IsModerator(Session *session) {
   SetIter<Name> name(moderators);
   while (++name) if (name->Matches(session)) return name;
   return NULL;
}

boolean Discussion::Permitted(Session *session) {
   SetIter<Name> name;

   if (IsCreator(session) || IsModerator(session)) return true;
   if (!Public && !Allowed(session)) return false;
   if (Denied(session)) return false;
   return true;
}

void Discussion::EnqueueOthers(OutputObj *out, Session *sender) {
   Pointer<OutputObj> hold(out); // Delete output if unused.
   SetIter<Session> session(members);
   while (++session) if (session != sender) session->Enqueue(out);
}

void Discussion::Destroy(Session *session) {
   if (IsCreator(session) || IsModerator(session)) {
      Session::RemoveDiscussion(this);
      destroyed = true;
      session->EnqueueOthers(new DestroyNotify(this, session));
      session->print("You have destroyed discussion %s.\n", ~name);
   } else {
      session->print("You are not a moderator of discussion %s.\n", ~name);
   }
}

void Discussion::Join(Session *session) {
   if (members.In(session)) {
      session->print("You are already a member of discussion %s.\n", ~name);
   } else {
      if (Permitted(session)) {
         EnqueueOthers(new JoinNotify(this, session), session);
         members.Add(session);
         session->print("You are now a member of discussion %s.\n", ~name);
      } else {
         session->print("You are not permitted to join discussion %s.\n",
                        ~name);
      }
   }
}

void Discussion::Quit(Session *session) {
   if (members.In(session)) {
      members.Remove(session);
      if (session->SignedOn) {
         EnqueueOthers(new QuitNotify(this, session), session);
         session->print("You are no longer a member of discussion %s.\n",
                        ~name);
      }
   } else {
      session->print("You are not a member of discussion %s.\n", ~name);
   }
}

void Discussion::Permit(Session *session, char *args) {
   Set<Session> matches;
   Session     *s;
   char        *user;
   Name        *n;

   if (IsCreator(session) || IsModerator(session)) {
      // Parse names the same way as /send, and process each name.
      String names;
      char  *next;
      ParseSendlist(args, names);
      int count = 0;
      for (user = names; user; user = next) {
         if ((next = strchr(user, Separator))) *next++ = 0;
         trim(user);
         if (!*user) continue;  // Skip empty names.
         count++;
         matches.Reset();       // Only use matches for this name.
         if (match(user, "others", 6)) {
            if (Public) {
               session->print("Discussion %s is already public.\n", ~name);
            } else {
               Public = true;
               session->EnqueueOthers(new PublicNotify(this, session));
               session->print("You have made discussion %s public.\n", ~name);
            }
         } else {
            if ((s = session->FindSession(user, matches))) {
               if (Public) {
                  if ((n = Denied(s))) {
                     do denied.Remove(n); while ((n = Denied(s))); // All.
                     s->Enqueue(new PermitNotify(this, session, true));
                     session->print("You have repermitted %s to discussion "
                                    "%s.\n", ~s->name, ~name);
                  } else if (Allowed(s)) {
                     session->print("%s is already explicitly permitted to "
                                    "public discussion %s.\n", ~s->name, ~name);
                  } else {
                     allowed.Add(s->name_obj);
                     s->Enqueue(new PermitNotify(this, session, false));
                     session->print("You have explicitly permitted %s to "
                                    "public discussion %s.\n", ~s->name, ~name);
                  }
               } else {
                  if ((n = Denied(s))) {
                     do denied.Remove(n); while ((n = Denied(s))); // All.
                     allowed.Add(s->name_obj);
                     s->Enqueue(new PermitNotify(this, session, true));
                     session->print("You have repermitted %s to discussion "
                                    "%s.\n", ~s->name, ~name);
                  } else if (Allowed(s)) {
                     session->print("%s is already permitted to discussion "
                                    "%s.\n", ~s->name, ~name);
                  } else {
                     allowed.Add(s->name_obj);
                     s->Enqueue(new PermitNotify(this, session, false));
                     session->print("You have permitted %s to discussion "
                                    "%s.\n", ~s->name, ~name);
                  }
               }
            } else {
               session->SessionMatches(user, matches);
            }
         }
      }
      if (!count) {
         session->output("Usage: /permit <disc> <person>[,<person>...]\n");
      }
   } else {
      session->print("You are not a moderator of discussion %s.\n", ~name);
   }
}

// Remove a depermitted member, notifying the members (including the removed
// member).
void Discussion::RemoveMember(Session *session, Session *s) {
   EnqueueOthers(new DepermitNotify(this, session, false, s), session);
   members.Remove(s);
   session->print("You have depermitted and removed %s from discussion %s.\n",
                  ~s->name, ~name);
}

void Discussion::Depermit(Session *session, char *args) {
   Set<Session> matches;
   Session     *s;
   char        *user;
   Name        *n;

   if (IsCreator(session) || IsModerator(session)) {
      // Parse names the same way as /send, and process each name.
      String names;
      char  *next;
      ParseSendlist(args, names);
      int count = 0;
      for (user = names; user; user = next) {
         if ((next = strchr(user, Separator))) *next++ = 0;
         trim(user);
         if (!*user) continue;  // Skip empty names.
         count++;
         matches.Reset();       // Only use matches for this name.
         if (match(user, "others", 6)) {
            if (Public) {
               Public = false;
               SetIter<Session> s(members);
               while (++s) if (!Allowed(s)) allowed.Add(s->name_obj);
               session->EnqueueOthers(new PrivateNotify(this, session));
               session->print("You have made discussion %s private.\n", ~name);
            } else {
               session->print("Discussion %s is already private.\n", ~name);
            }
         } else {
            if ((s = session->FindSession(user, matches))) {
               // (A session may be denied already, but still be a member,
               // if another session for the same user was depermitted.)
               if (Public) {
                  while ((n = Allowed(s))) allowed.Remove(n);
                  if (Denied(s)) {
                     if (members.In(s)) {
                        RemoveMember(session, s);
                     } else {
                        session->print("%s is already depermitted from "
                                       "discussion %s.\n", ~s->name, ~name);
                     }
                  } else {
                     denied.Add(s->name_obj);
                     if (members.In(s)) {
                        RemoveMember(session, s);
                     } else {
                        s->Enqueue(new DepermitNotify(this, session, false, 0));
                        session->print("You have depermitted %s from "
                                       "discussion %s.\n", ~s->name, ~name);
                     }
                  }
               } else {
                  if ((n = Allowed(s))) {
                     do allowed.Remove(n); while ((n = Allowed(s))); // All.
                     if (members.In(s)) {
                        RemoveMember(session, s);
                     } else {
                        s->Enqueue(new DepermitNotify(this, session, false, 0));
                        session->print("You have depermitted %s from "
                                       "discussion %s.\n", ~s->name, ~name);
                     }
                  } else if (Denied(s)) {
                     if (members.In(s)) {
                        RemoveMember(session, s);
                     } else {
                        session->print("%s is already explicitly depermitted "
                                       "from private discussion %s.\n",
                                       ~s->name, ~name);
                     }
                  } else {
                     denied.Add(s->name_obj);
                     if (members.In(s)) {
                        RemoveMember(session, s);
                     } else {
                        s->Enqueue(new DepermitNotify(this, session, true, 0));
                        session->print("You have explicitly depermitted %s "
                                       "from private discussion %s.\n",
                                       ~s->name, ~name);
                     }
                  }
               }
            } else {
               session->SessionMatches(user, matches);
            }
         }
      }
      if (!count) {
         session->output("Usage: /depermit <disc> <person>[,<person>...]\n");
      }
   } else {
      session->print("You are not a moderator of discussion %s.\n", ~name);
   }
}

void Discussion::Appoint(Session *session, char *args) {
   Set<Session> matches;
   Session     *s;
   char        *user;

   if (IsCreator(session) || IsModerator(session) || session->priv >= 50) {
      // Parse names the same way as /send, and process each name.
      String names;
      char  *next;
      ParseSendlist(args, names);
      int count = 0;
      for (user = names; user; user = next) {
         if ((next = strchr(user, Separator))) *next++ = 0;
         trim(user);
         if (!*user) continue;  // Skip empty names.
         count++;
         matches.Reset();       // Only use matches for this name.
         if ((s = session->FindSession(user, matches))) {
            if (IsModerator(s)) {
               session->print("%s is already a moderator of discussion %s.\n",
                              ~s->name, ~name);
            } else {
               moderators.Add(s->name_obj);
               Pointer<OutputObj> out(new AppointNotify(this, session, s));
               EnqueueOthers(out, session);
               // Also notify the session if it isn't a member.
               if (s != session && !members.In(s)) s->Enqueue(out);
               session->print("You have appointed %s as a moderator of "
                              "discussion %s.\n", ~s->name, ~name);
            }
         } else {
            session->SessionMatches(user, matches);
         }
      }
      if (!count) {
         session->output("Usage: /appoint <disc> <person>[,<person>...]\n");
      }
   } else {
      session->print("You are not a moderator of discussion %s.\n", ~name);
   }
}

void Discussion::Unappoint(Session *session, char *args) {
   Set<Session> matches;
   Session     *s;
   char        *user;
   Name        *n;

   if (IsCreator(session) || IsModerator(session)) {
      // Parse names the same way as /send, and process each name.
      String names;
      char  *next;
      ParseSendlist(args, names);
      int count = 0;
      for (user = names; user; user = next) {
         if ((next = strchr(user, Separator))) *next++ = 0;
         trim(user);
         if (!*user) continue;  // Skip empty names.
         count++;
         matches.Reset();       // Only use matches for this name.
         if ((s = session->FindSession(user, matches))) {
            if ((n = IsModerator(s))) {
               do moderators.Remove(n); while ((n = IsModerator(s))); // All.
               Pointer<OutputObj> out(new UnappointNotify(this, session, s));
               EnqueueOthers(out, session);
               // Also notify the session if it isn't a member.
               if (s != session && !members.In(s)) s->Enqueue(out);
               session->print("You have unappointed %s as a moderator of "
                              "discussion %s.\n", ~s->name, ~name);
            } else {
               session->print("%s is not a moderator of discussion %s.\n",
                              ~s->name, ~name);
            }
         } else {
            session->SessionMatches(user, matches);
         }
      }
      if (!count) {
         session->output("Usage: /unappoint <disc> <person>[,<person>...]\n");
      }
   } else {
      session->print("You are not a moderator of discussion %s.\n", ~name);
   }
}
