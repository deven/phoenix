// -*- C++ -*-
//
// Event and derived classes, implementations.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#include "phoenix.h"

void ShutdownEvent::ShutdownWarning(char *by, time_t when)
{
   final = false;
   Log("Shutdown requested by %s in %d seconds.", by, (int) when);
   Session::announce("\a>>> This server will shutdown in %d seconds... <<<\n\a",
                     (int) when);
}

void ShutdownEvent::FinalWarning()
{
   final = true;
   SetRelTime(FinalWarningTime);
   Log("Final shutdown warning.");
   Session::announce("\a>>> Server shutting down NOW!  Goodbye. <<<\n\a");
}

void ShutdownEvent::ShutdownServer()
{
   Log("Server down.");
   if (logfile) fclose(logfile);
   logfile = NULL;
   exit(0);
}

boolean ShutdownEvent::Execute()
{
   if (final) {
      ShutdownServer();
      return false;
   } else {
      FinalWarning();
      return true;
   }
}

void RestartEvent::RestartWarning(char *by, time_t when)
{
   final = false;
   Log("Restart requested by %s in %d seconds.", by, (int) when);
   Session::announce("\a>>> This server will restart in %d seconds... <<<\n\a",
                     (int) when);
}

void RestartEvent::FinalWarning()
{
   final = true;
   SetRelTime(FinalWarningTime);
   Log("Final restart warning.");
   Session::announce("\a>>> Server restarting NOW!  Goodbye. <<<\n\a");
}

void RestartEvent::RestartServer()
{
   Log("Restarting server.");
   FD::CloseAll();              // (The log file will be closed by execl().)

#ifdef HAVE_PSELECT
   // Unblock SIGQUIT and SIGTERM for the new server process.  (See main().)
   sigset_t signals;
   sigemptyset(&signals);
   sigaddset(&signals, SIGQUIT);
   sigaddset(&signals, SIGTERM);
   sigprocmask(SIG_UNBLOCK, &signals, NULL);
#endif

   // Restart server with the same port and debug mode.
   char port[16];
   snprintf(port, sizeof(port), "%d", ServerPort);
   if (ServerDebug) {
      execl(SERVER_PATH, SERVER_PATH, "--debug", "--port", port,
            (const char *) NULL);
   } else {
      execl(SERVER_PATH, SERVER_PATH, "--port", port, (const char *) NULL);
   }
   error(SERVER_PATH);
}

boolean RestartEvent::Execute()
{
   if (final) {
      RestartServer();
      return false;
   } else {
      FinalWarning();
      return true;
   }
}

boolean LoginTimeoutEvent::Execute()
{
   telnet->output("\nLogin timed out!\n");
   telnet->Close();
   return false;
}

boolean CloseTimeoutEvent::Execute()
{
   telnet->Closed();            // Stop waiting for TIMING-MARK replies.
   return false;
}
