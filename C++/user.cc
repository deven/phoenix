// -*- C++ -*-
//
// User class implementation.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#include "phoenix.h"

List<User> User::users;
List<User> User::removed;

User::User(const char *login, const char *pass, const char *names, const char *bl, int p): user(login),
   password(pass), blurb(bl), priv(p)
{
   SetReserved(names);
   users.AddTail(this);
}

// Add a reserved name (trimmed), unless it's empty.
static void AddReserved(List<StringObj> &reserved, const char *name, size_t n)
{
   Pointer<StringObj> obj(new StringObj(name, n));
   obj->trim();
   if (obj->length()) reserved.AddTail(obj);
}

void User::SetReserved(const char *names)
{
   reserved.Reset();
   if (names) {
      const char *name = names;
      for (const char *p = name; *p; p++) {
         if (*p == ',') {
            AddReserved(reserved, name, p - name);
            name = p + 1;
         }
      }
      AddReserved(reserved, name, strlen(name));
   }
}

User *User::GetUser(const char *login)
{
   ListIter<User> u(users);
   while (++u) if (!strcasecmp(~u->user, login)) return u;
   return NULL;
}

User *User::Update(const char *login, const char *pass, const char *names, const char *defblurb, int p)
{
   User *u = GetUser(login);
   if (!u) {
      // Reuse the user object if the user was removed from the password file
      // and then restored, so existing sessions still refer to the same user.
      ListIter<User> r(removed);
      while (++r) if (!strcasecmp(~r->user, login)) break;
      if ((u = r)) {
         users.AddTail(u);
         removed.Remove(u);
      } else {
         u = new User(login, pass, names, defblurb, p);
      }
   }
   u->password = pass;
   u->SetReserved(names);
   u->blurb = defblurb;
   u->priv  = p;
   return u;
}

void User::UpdateAll()          // Update all user entries from password file.
{
   static time_t last = 0;
   struct stat st;
   char buf[BufSize], *username, *password, *names, *priv, *p;
   Set<User> found;             // Users found in password file.

   // Skip update if password file is unchanged.
   if (stat("passwd", &st)) st.st_mtime = 0;
   if (st.st_mtime && st.st_mtime == last) return;

   FILE *pw = fopen("passwd", "r");
   if (pw) {
      while (fgets(buf, BufSize, pw)) {
         // Read the rest of the line, if it didn't fit in the buffer.
         String line(buf);
         while (!strchr(buf, '\n') && fgets(buf, BufSize, pw)) line.append(buf);

         p        = username = line;
         if (*username == '#') continue;
         password = names    = priv = NULL;
         while (*p) if (*p == ':') { *p++ = 0; password = p; break; } else p++;
         while (*p) if (*p == ':') { *p++ = 0; names = p; break; } else p++;
         while (*p) if (*p == ':') { *p++ = 0; priv = p; break; } else p++;
         if (!priv) continue;
         found.Add(Update(username, password, names, NULL,
                          priv ? atoi(priv) : 0));
      }
      fclose(pw);

#ifdef GUEST_ACCESS
      // Keep the "guest" account.
      User *guest = GetUser("guest");
      if (guest) found.Add(guest);
#endif

      // Remove any users no longer in the password file.
      Set<User>      gone;
      ListIter<User> u(users);
      while (++u) if (!found.In(u)) gone.Add(u);
      SetIter<User> g(gone);
      while (++g) {
         removed.AddTail(g);
         users.Remove(g);

         // Close any detached sessions, which could never be reattached.
         // (Not immediately, since sessions may be in use by the caller.)
         ListIter<Session> s(g->sessions);
         while (++s) if (!s->telnet) events.Enqueue(new RemovedUserEvent(s));
      }

      // Save modification time, unless the file could still be modified
      // again within the same second.
      last = st.st_mtime < time(NULL) ? st.st_mtime : 0;
   }

#ifdef GUEST_ACCESS
   // Create the "guest" account.
   Update("guest", NULL, NULL, NULL, 0);
#endif
}

// Check if the user has been removed from the password file.
boolean User::Removed()
{
   UpdateAll();                 // Update user accounts.
   return boolean(!users.In(this));
}

const char *User::FindReserved(const char *name, User *&user)
{
   UpdateAll();                 // Update user accounts.

   ListIter<User> u(users);
   while (++u) {
      ListIter<StringObj> reserved(u->reserved);
      while (++reserved) {
         if (!strcasecmp(~*reserved, name)) {
            user = u;
            return ~*reserved;
         }
      }
   }
   user = NULL;
   return NULL;
}
