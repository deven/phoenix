// -*- C++ -*-
//
// General header file.
//
// Copyright 1992-2021 Deven T. Corzine <deven@ties.org>
//
// SPDX-License-Identifier: MIT
//

// Check if previously included.
#ifndef _GENERAL_H
#define _GENERAL_H 1

// Mark an intentional fallthrough to the next case of a switch statement.
#if __cplusplus >= 201703L
#define FALLTHROUGH [[fallthrough]]
#elif defined(__has_attribute)
#if __has_attribute(fallthrough)
#define FALLTHROUGH __attribute__((fallthrough))
#endif
#endif
#ifndef FALLTHROUGH
#define FALLTHROUGH
#endif

// Check arguments of functions with printf-style format strings.
#ifdef __GNUC__
#define PRINTF_FORMAT(f, a) __attribute__((format(printf, f, a)))
#else
#define PRINTF_FORMAT(f, a)
#endif

// Class declarations.
class Block;
class Discussion;
class FD;
class FDTable;
class Line;
class Listen;
class OutputBuffer;
class Event;
class EventQueue;
class Sendlist;
class Session;
class Telnet;
class Timestamp;
class User;

void *operator new     (size_t s); // Provide a basic new operator.
void *operator new[]   (size_t s); // Provide a basic new[] operator.
void  operator delete  (void *p); // Provide a basic delete operator.
void  operator delete[](void *p); // Provide a basic delete[] operator.
void  operator delete  (void *p, size_t s); // Provide a basic delete operator.
void  operator delete[](void *p, size_t s); // Provide a basic delete[] operator.

#endif // general.h
