# Phoenix CMC - Conferencing system server

This conferencing system (initially named "conf" for lack of a better name) is
a type of [Computer-Mediated
Communication](https://en.wikipedia.org/wiki/Computer-mediated_communication)
(CMC) system, more commonly known as an
[Instant Messaging](https://en.wikipedia.org/wiki/Instant_messaging) (IM)
system.  (CMC systems also encompass non-interactive systems such as
[email](https://en.wikipedia.org/wiki/Email) and
[Usenet News](https://en.wikipedia.org/wiki/Usenet).)

This CMC imitates the text-based user interface of CONNECT, an earlier CMC
system developed by a group of students at [Rensselaer Polytechnic
Institute](https://en.wikipedia.org/wiki/Rensselaer_Polytechnic_Institute) in
[Troy, NY](https://en.wikipedia.org/wiki/Troy,_New_York), starting in early
1986.  CONNECT was written as a replacement for an earlier CMC at RPI named CB.
CONNECT ran under the obscure [Michigan Terminal
System](https://en.wikipedia.org/wiki/Michigan_Terminal_System) (MTS)
mainframe operating system, used in production by only about 13 sites
worldwide.  Note that these are early systems; MTS (1967) predates
[UNIX](https://en.wikipedia.org/wiki/Unix) (1969) and CONNECT (1986) predates
[Internet Relay Chat](https://en.wikipedia.org/wiki/Internet_Relay_Chat) (IRC),
which was started in 1988.  The CONNECT user base migrated to a new CMC named
Clover when CONNECT was forced to shut down on June 30, 1991.

Clover was started in 1989, intended as a next-generation successor to CONNECT.
 An unfinished prototype was rushed into production, just in time to take the
place of CONNECT after it was shut down.  Clover was implemented in C under
UNIX, using a custom
[UDP](https://en.wikipedia.org/wiki/User_Datagram_Protocol)-based protocol,
which requires users to run a custom Clover client program to connect to the
server.  Unfortunately, Clover suffers from bugs and stability problems, mainly
due to being rushed into production.

This CMC system was written as a potential replacement for Clover.  Like
Clover, it is also implemented in C under UNIX and imitates the CONNECT
user interface.  Unlike Clover, it uses the standard
[TELNET](https://en.wikipedia.org/wiki/Telnet) protcol over
[TCP](https://en.wikipedia.org/wiki/Transmission_Control_Protocol), so users
can connect to the server with a standard TELNET client, instead of needing to
run a special client program.  For efficiency, the server is implemented as a
single-threaded [select](https://en.wikipedia.org/wiki/Select_(Unix))-based
[event loop](https://en.wikipedia.org/wiki/Event_loop) using
[non-blocking I/O](https://en.wikipedia.org/wiki/Asynchronous_I/O),
implementing the TELNET protocol with a state machine.

Initial development of this server began on November 30, 1992.

## Running the server

The server is being ported to [Rust](https://www.rust-lang.org/).  (The
original C++ version is in the `C++` directory.)  To build and install it:

    cargo build --release
    install target/release/phoenixd /usr/local/sbin
    install target/release/makepw /usr/local/bin

Then run `phoenixd`, or `phoenixd --daemonize` to run it in the background.  In
the foreground, Ctrl-C shuts it down, after a warning to the users.  It runs
with its library directory, `/usr/local/lib/phoenix`, as its current directory.
The log files are in the `logs` directory in there, and `log` is a link to the
latest one.  Users connect with `telnet <host> 9999`.

### Configuration

Every setting can be given on the command line, in an environment variable, or
in the file `config.toml` in the library directory, in this order of priority.
[`config.example.toml`](config.example.toml) has all settings for the file,
with their defaults and what they mean, and `phoenixd --help` lists the options
and the variables.  For example, these do the same:

    phoenixd --telnet-port 2323 --login-timeout 120

    PHOENIX_TELNET_PORT=2323 PHOENIX_LOGIN_TIMEOUT=120 phoenixd

    # config.toml
    [telnet]
    port = 2323

    [users]
    login_timeout = 120

The file is read when the server starts or is restarted.

The server refuses to run as root unless it is told which user to run as.  With
`user = "phoenix"`, it can be started as root to use a port below 1024, such
as the standard port 23, and runs as that user once the port is open.

To start the server from `cron`, for example every few minutes in case it isn't
running, use `phoenixd --cron`.  This does nothing if it is, and runs the server
in the background if it isn't.

### User accounts

The file `passwd` in the library directory has a line for each account:

    username:password:reserved names:privilege level

The password is encrypted with `makepw`.  An empty one means that none is
needed.  Reserved names are separated by commas, and nobody else can use them;
the first one is the default name of the user.  Administrators have privilege
level 50 or more.

Lines which start with `#` are comments.  A line can also have further fields
or a comment after the privilege level, for your own notes.  The server ignores
them, and keeps them when a password is changed.

Changes of this file are noticed within a few seconds.  It must end with a
newline, or it is taken to be incomplete and isn't used.  Users can change
their own passwords with `/passwd`.

Unless `enable_guests` is off, anyone can sign on as `guest` without a
password.

### Commands for administrators

| Command | Effect |
|---|---|
| `!display [<setting>,...]` | Display the settings of the server |
| `!set <setting>=<value>` | Change a setting until the server is restarted |
| `!tasks` | List what the server is doing, to find problems |
| `!passwd restore` | Write the password file again if it is damaged |
| `!nuke <user>` | Disconnect a user, or close a session which is detached |
| `!restart [<seconds>\|!\|cancel]` | Restart the server, in 30 seconds by default |
| `!down [<seconds>\|!\|cancel]` | Shut the server down |

A setting is read from the configuration again when the server is restarted, so
what was changed with `!set` is only temporary.
