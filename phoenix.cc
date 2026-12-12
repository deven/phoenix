// -*- C++ -*-
//
// Main program.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

#include "phoenix.h"

#ifndef HAVE_STRERROR
extern int   sys_nerr;
extern char *str_errlist[];

char *strerror(int n)
{
   static String msg;

   if (n >= 0 && n < sys_nerr) {
      return (char *) sys_errlist[n];
   } else {
      msg.sprintf("Unknown error %d", n);
      return ~msg;
   }
}
#endif

// Global variables.
EventQueue     events;            // Server event queue.
Pointer<Event> Shutdown;          // Pointer to Shutdown event, if any.
FILE          *logfile = NULL;    // log file
Timestamp      ServerStartTime;   // time server started
int            ServerStartUptime; // system uptime when server started
int            ServerPort;        // TCP port server is listening on
boolean        ServerDebug;       // server running in debug mode?

// XXX Should logfile use non-blocking code instead?

// Provide basic new and delete operators.
void *operator new     (size_t s)          { return malloc(s); }
void *operator new[]   (size_t s)          { return malloc(s); }
void  operator delete  (void *p)           { free(p); }
void  operator delete[](void *p)           { free(p); }
void  operator delete  (void *p, size_t)   { free(p); }
void  operator delete[](void *p, size_t)   { free(p); }

// XXX class Log?
void OpenLog()                    // Open log file.
{
   String     filename;
   Timestamp  t;
   struct tm *tm;

   if (!(tm = t.localtime())) error("OpenLog(): localtime");
   filename.sprintf("logs/%04d%02d%02d-%02d%02d%02d", tm->tm_year + 1900,
                    tm->tm_mon + 1, tm->tm_mday, tm->tm_hour, tm->tm_min,
                    tm->tm_sec);
   if (!(logfile = fopen(~filename, "a"))) error("OpenLog(): %s", ~filename);
   setvbuf(logfile, NULL, _IOLBF, 0);
   fcntl(fileno(logfile), F_SETFD, FD_CLOEXEC); // Close log file on exec.
   unlink("log");
   if (symlink(~filename, "log") == -1) error("OpenLog(): log -> %s", ~filename);
   fprintf(stderr, "Logging on \"%s\".\n", ~filename);
}

// XXX Use << operator instead of printf() formats?
void Log(const char *format, ...)       // XXX log message
{
   String    msg;
   va_list   ap;
   Timestamp t;

   if (!logfile) return;
   va_start(ap, format);
   msg.vsprintf(format, ap);
   va_end(ap);
   (void) fprintf(logfile, "[%s] %s\n", t.date(4, 15), ~msg);
}

void warn(const char *format, ...)      // XXX print error message
{
   String    msg;
   va_list   ap;
   Timestamp t;

   va_start(ap, format);
   msg.vsprintf(format, ap);
   va_end(ap);
   if (errno) msg.sprintf("%s: %s", ~msg, strerror(errno));
   (void) fprintf(stderr, "\n%s\n", ~msg);
   if (logfile) (void) fprintf(logfile, "[%s] %s\n", t.date(4, 15), ~msg);
}

void error(const char *format, ...)     // XXX print error message and exit
{
   String    msg;
   va_list   ap;
   Timestamp t;

   va_start(ap, format);
   msg.vsprintf(format, ap);
   va_end(ap);
   if (errno) msg.sprintf("%s: %s", ~msg, strerror(errno));
   (void) fprintf(stderr, "\n%s\n", ~msg);
   if (logfile) {
      (void) fprintf(logfile, "[%s] %s\n", t.date(4, 15), ~msg);
      fclose(logfile);
   }
   exit(1);
}

void crash(const char *format, ...)     // XXX print error message and crash
{
   String    msg;
   va_list   ap;
   Timestamp t;

   va_start(ap, format);
   msg.vsprintf(format, ap);
   va_end(ap);
   (void) fprintf(stderr, "\n%s\n", ~msg);
   if (logfile) {
      (void) fprintf(logfile, "[%s] %s\n", t.date(4, 15), ~msg);
      fclose(logfile);
   }
   abort();
   exit(-1);
}

// Signal received by quit(), if any.
static volatile sig_atomic_t QuitSignal = 0;

// Since it's unsafe to do anything more in a signal handler, just save the
// signal number for HandleQuitSignal() to handle in the main loop.
void quit(int sig)                // received SIGQUIT or SIGTERM
{
   QuitSignal = sig;
}

void HandleQuitSignal()           // Handle SIGQUIT or SIGTERM, if received.
{
   int sig = QuitSignal;

   if (!sig) return;
   QuitSignal = 0;

   if (Shutdown) {
      Log("Additional shutdown signal %d received.", sig);
   } else {
      String signal;

      signal.sprintf("signal %d", sig);
      events.Enqueue(Shutdown = new ShutdownEvent(~signal, 5));
   }
}

int SystemUptime()                // Get system uptime, if available.
{
   int uptime = 0;
   FILE *fp = fopen("/proc/uptime", "r");

   if (fp) {
      if (fscanf(fp, "%d", &uptime) != 1) uptime = 0;
      fclose(fp);
   }
   return uptime;
}

void trim(char *&input)
{
   while (*input && isspace(*input)) input++;
   char *p = input;
   while (*p) p++;
   while (p > input && isspace(p[-1])) p--;
   *p = 0;
}

char *getword(char *&input, char separator)
{
   while (*input && isspace(*input)) input++;
   char *p = input;
   while (*input && !isspace(*input) && *input != separator) input++;
   if (*input) {
      while (*input && isspace(*input)) *input++ = 0;
      if (*input == separator) *input++ = 0;
      while (*input && isspace(*input)) *input++ = 0;
   }
   return *p ? p : NULL;
}

char *match(char *&input, const char *keyword, int min) {
   char *p = input;
   const char *q = keyword;
   int i;

   if (!min) min = strlen(keyword);
   for (i = 0; *q; p++, q++, i++) {
      if (isspace(*p) || !*p) break;
      if ((isupper(*p) ? tolower(*p) : *p) !=
          (isupper(*q) ? tolower(*q) : *q)) return NULL;
   }
   if ((*p && !isspace(*p) && !*q) || i < min) return NULL;
   while (isspace(*p)) p++;
   return input = p;
}

static char usage[] = "Usage: %s [--cron] [--debug] [--port %d]\n";

int main(int argc, char **argv)   // main program
{
   int     pid;                   // server process number
   int     fd;                    // file descriptor for /dev/null
   int     port  = 0;             // TCP port to use
   int     opts  = 1;             // option parsing flag
   int     arg;                   // current argument
   boolean cron  = false;         // --cron option
   boolean debug = false;         // --debug option

   // Check for command-line options.
   for (arg = 1; arg < argc && argv[arg]; arg++) {
      if (opts && !strcmp(argv[arg], "--")) {
         opts = 0;
      } else if (opts && !strcmp(argv[arg], "--help")) {
         fprintf(stdout, usage, argv[0], PORT);
         exit(0);
      } else if (opts && !strcmp(argv[arg], "--version")) {
         fprintf(stdout, "Phoenix %s (C++ version)\n", VERSION);
         exit(0);
      } else if (opts && !strcmp(argv[arg], "--cron")) {
         cron = true;
      } else if (opts && !strcmp(argv[arg], "--debug")) {
         debug = true;
      } else if (opts && !strcmp(argv[arg], "--port")) {
         if (++arg < argc && argv[arg]) {
            char *end;
            long  num = strtol(argv[arg], &end, 10);
            if (*end || num < 1 || num > 65535) {
               fprintf(stderr, "%s: invalid port number \"%s\"\n", argv[0],
                       argv[arg]);
               exit(1);
            }
            port = num;
         } else {
            fprintf(stderr, usage, argv[0], PORT);
            exit(1);
         }
      } else {
         fprintf(stderr, usage, argv[0], PORT);
         exit(1);
      }
   }

   // Use configured default port if not specified.
   if (!port) port = PORT;

   // Save port and debug mode for restarting server.
   ServerPort  = port;
   ServerDebug = debug;

   // If --cron option was given, check if the listening port is busy.
   if (cron && Listen::PortBusy(port)) exit(0);

   // Mark server start with current time and system uptime if available.
   ServerStartTime   = 0;
   ServerStartUptime = SystemUptime();

   // Change to LIBDIR (create if necessary).
   if (chdir(LIBDIR)) {
      if (errno == ENOENT && mkdir(LIBDIR, 0700)) {
         error("mkdir(\"%s\", 0700)", LIBDIR);
      }
      if (chdir(LIBDIR)) error("chdir(\"%s\")", LIBDIR);
   }

   // Create logs subdirectory (ignore errors since it may exist), open log.
   mkdir("logs", 0700);         // ignore errors
   OpenLog();

   // Open listening port.
   Listen::Open(port);

#if defined(HAVE_FORK) && defined(HAVE_WORKING_FORK)
   // Fork subprocess and exit parent.
   if (debug) {
      Log("Started Phoenix server, version %s.", VERSION);
      Log("Listening for connections on TCP port %d. (pid %d)", port, getpid());
   } else {
      switch (pid = fork()) {
      case 0:
         switch (pid = fork()) {
         case 0:
            setsid();

            // Redirect stdin, stdout and stderr to /dev/null.  (Closing them
            // would allow the file descriptors to be reused, which would make
            // a restarted server close its own log file and listening port.)
            if ((fd = open("/dev/null", O_RDWR)) != -1) {
               dup2(fd, 0);
               dup2(fd, 1);
               dup2(fd, 2);
               if (fd > 2) close(fd);
            }
            Log("Started Phoenix server, version %s.", VERSION);
            Log("Listening for connections on TCP port %d. (pid %d)", port,
                getpid());
            break;
         case -1:
            error("main(): fork()");
            break;
         default:
            fprintf(stderr, "Started Phoenix server, version %s.\n"
                    "Listening for connections on TCP port %d. (pid %d)\n",
                    VERSION, port, pid);
            exit(0);
            break;
         }
         break;
      case -1:
         error("main(): fork()");
         break;
      default:
         int status;
         wait(&status);
         exit(!WIFEXITED(status) || WEXITSTATUS(status));
         break;
      }
   }
#else
   Log("Started Phoenix server, version %s. (pid %d)", VERSION, getpid());
   Log("Listening for connections on TCP port %d.", port);
#endif

   // Setup signal handlers.
#ifdef USE_SIGIGNORE
   sigignore(SIGHUP);
   sigignore(SIGINT);
   sigignore(SIGPIPE);
   sigignore(SIGALRM);
#else
   signal(SIGHUP,  SIG_IGN);
   signal(SIGINT,  SIG_IGN);
   signal(SIGPIPE, SIG_IGN);
   signal(SIGALRM, SIG_IGN);
#endif
   signal(SIGQUIT, quit);
   signal(SIGTERM, quit);

#ifdef HAVE_PSELECT
   // Block SIGQUIT and SIGTERM, except while waiting in FDTable::Select(),
   // so they can't be missed between HandleQuitSignal() and pselect().
   sigset_t signals;
   sigemptyset(&signals);
   sigaddset(&signals, SIGQUIT);
   sigaddset(&signals, SIGTERM);
   sigprocmask(SIG_BLOCK, &signals, NULL);
#endif

   // Main loop.
   while(1) {
      HandleQuitSignal();
      Session::CheckShutdown();
      FD::Select(events.Execute());
   }
}
