# -*- Autoconf -*-
#
# Master autoconf configuration file.
#
# Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
#
# SPDX-License-Identifier: MIT
#

AC_PREREQ([2.71])
AC_INIT([Phoenix], m4_esyscmd([./version-gen]), [bugs@phoenix-cmc.org])

AM_INIT_AUTOMAKE([tar-v7])
AC_CONFIG_SRCDIR([phoenix.cc])
AC_CONFIG_HEADERS([config.h])
AC_CONFIG_MACRO_DIRS([m4])

# Argument handling.
AC_ARG_ENABLE(port,
   [  --enable-port=9999      TCP port number to listen on (TELNET default is 23)],
   AC_DEFINE_UNQUOTED(PORT, $enableval, [Define TCP port number to listen on.  (TELNET protocol default is 23.)]),
   AC_DEFINE(PORT, 9999, [Define TCP port number to listen on.  (TELNET protocol default is 23.)])
)
AC_ARG_ENABLE(guest,
   [  --disable-guest         disable guest access], [],
   [enable_guest=yes]
)
if test "$enable_guest" != no; then
   AC_DEFINE(GUEST_ACCESS, 1, [Define to enable guest access.])
fi

# Get canonical host-system type.
AC_CANONICAL_HOST

# Checks for programs.
AC_PROG_CXX
AC_PROG_CC

# Checks for libraries.
AC_CHECK_LIB([crypt], [crypt])
AX_LIB_SOCKET_NSL

# Checks for header files.
AC_CHECK_HEADERS([arpa/inet.h crypt.h fcntl.h memory.h netdb.h netinet/in.h strings.h sys/ioctl.h sys/select.h sys/socket.h sys/time.h sys/wait.h unistd.h])

# Checks for typedefs, structures, and compiler characteristics.
AC_CHECK_HEADER_STDBOOL
AC_TYPE_SIZE_T
AX_CXX_BOOL
AX_CXX_EXCEPTIONS
AX_CXX_RTTI

# Check for socklen_t type.
AC_CHECK_TYPE([socklen_t], , [AC_DEFINE([socklen_t], [int],
  [Define to 'int' if <sys/socket.h> does not define.])], [AC_INCLUDES_DEFAULT
#ifdef HAVE_SYS_SOCKET_H
#include <sys/socket.h>
#endif])

# Checks for library functions.
AC_FUNC_ERROR_AT_LINE
AC_FUNC_FORK
AC_FUNC_MALLOC
AC_FUNC_REALLOC
AC_CHECK_FUNCS([crypt_gensalt getpass pselect strerror])
AC_CHECK_FUNCS([crypt inet_ntoa memmove memset mkdir select socket strcasecmp strchr strncasecmp], [], [AC_MSG_ERROR([Required function $ac_func() not found!])])

# Apply GCC-specific options only if GCC is in use.
if test "$GCC" = yes; then
  # Use "gcc" driver instead of "g++" driver, since libstdc++ is not needed.
  CXX="$CC"

  # Enable all common warnings, plus extra and pedantic warnings, and also
  # warnings for implicit fallthrough between switch cases (not enabled by
  # "-Wextra" for Clang), then use "-Werror" to make all warnings fatal.
  WARNINGS="-Wall -Wextra -Wpedantic -Wimplicit-fallthrough -Werror"
  CFLAGS="$CFLAGS $WARNINGS"
  CXXFLAGS="$CXXFLAGS $WARNINGS"

  # Add "-fno-exceptions" option to disable exceptions, if supported.
  if test "$ax_cv_cxx_exceptions" = yes; then
    CFLAGS="$CFLAGS -fno-exceptions"
    CXXFLAGS="$CXXFLAGS -fno-exceptions"
  fi

  # Add "-fno-rtti" option to disable RTTI, if supported.
  if test "$ax_cv_cxx_rtti" = yes; then
    CFLAGS="$CFLAGS"
    CXXFLAGS="$CXXFLAGS -fno-rtti"
  fi

  # Add "-fno-threadsafe-statics" option to disable thread-safe initialization
  # of local static variables (unnecessary, since the server is single-threaded),
  # if supported.  (This is a C++ option, so it's not added to CFLAGS.)
  AC_LANG_PUSH([C++])
  save_CXXFLAGS="$CXXFLAGS"
  CXXFLAGS="$CXXFLAGS -fno-threadsafe-statics"
  AC_COMPILE_IFELSE([AC_LANG_PROGRAM([], [])], [], [CXXFLAGS="$save_CXXFLAGS"])
  AC_LANG_POP([C++])
fi

# Apply Cygwin-specific options only if running under Cygwin.
case $host_os in
  *cygwin* )
    CFLAGS="$CFLAGS -DFD_SETSIZE=256"
    CXXFLAGS="$CXXFLAGS -DFD_SETSIZE=256"
    ;;
esac

AC_CONFIG_FILES([Makefile])
AC_OUTPUT
