/* -*- C -*-
 *
 * Utility program to encrypt a single password in standard Unix "crypt" form.
 *
 * Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
 *
 * SPDX-License-Identifier: MIT
 *
 */

#include "config.h"
#include <stdio.h>
#include <time.h>

#ifdef HAVE_STDLIB_H
#include <stdlib.h>
#endif

#ifdef HAVE_UNISTD_H
#include <unistd.h>
#endif

#ifdef HAVE_STRING_H
#include <string.h>
#endif

#ifdef HAVE_STRINGS_H
#include <strings.h>
#endif

#ifdef HAVE_CRYPT_H
#include <crypt.h>
#endif

#ifndef HAVE_GETPASS
#error getpass() required!
#endif

static char *usage = "Usage: %s [<password>]\n";
#ifndef HAVE_CRYPT_GENSALT
static char *key   = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789./";
#endif

int main(int argc, char **argv)
{
   char *password = NULL;
   char *setting, *hash, *p;
   int   opts     = 1;
   int   arg;
   char  pw[256];
#ifndef HAVE_CRYPT_GENSALT
   char  salt[3];
#endif

   for (arg = 1; arg < argc && argv[arg]; arg++) {
      if (opts && !strcmp(argv[arg], "--")) {
         opts = 0;
      } else if (opts && !strcmp(argv[arg], "--help")) {
         fprintf(stdout, usage, argv[0]);
         exit(0);
      } else if (opts && !strcmp(argv[arg], "--version")) {
         fprintf(stdout, "makepw %s\n", VERSION);
         exit(0);
      } else if (opts && argv[arg][0] == '-') {
         fprintf(stderr, usage, argv[0]);
         exit(1);
      } else if (password == NULL) {
         password = argv[arg];
      } else {
         fprintf(stderr, usage, argv[0]);
         exit(1);
      }
   }

#ifdef HAVE_CRYPT_GENSALT
   /* Use the system's preferred hashing method with a random salt. */
   setting = crypt_gensalt(NULL, 0, NULL, 0);
   if (!setting) {
      perror("crypt_gensalt");
      exit(1);
   }
#else
   sleep(1);
   srandom(time(NULL));
   salt[0] = key[random() & 63];
   salt[1] = key[random() & 63];
   salt[2] = 0;
   setting = salt;
#endif

   if (!password) {
      while (1) {
         p = getpass("Enter password: ");
         if (!p || !*p) exit(0);
         if (strlen(p) >= sizeof(pw)) {
            fprintf(stderr, "Password too long.\n");
            continue;
         }
         strcpy(pw, p);
         p = getpass("Re-enter password to verify: ");
         if (p && !strcmp(pw, p)) break;
      }
      password = pw;
   }

   hash = crypt(password, setting);
   if (!hash || *hash == '*') {
      fprintf(stderr, "Unable to encrypt password.\n");
      exit(1);
   }
   if (password == pw) {
      printf("Encrypted password: %s\n", hash);
   } else {
      printf("%s\n", hash);
   }

   return 0;
}
