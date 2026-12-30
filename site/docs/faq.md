# FAQ and troubleshooting

## Does closing the window stop my agents?

No. The window is only a view. The daemon keeps every terminal running; `qoop` in any other
window brings the same tabs back. `qoop stop` is what ends them.

## What happens after a reboot?

The tabs, spaces and panes come back with their history the next time you run `qoop`. On a
computer paired with a phone they come back by themselves, unless `qoop stop` ended them. The
programs inside them do not survive a reboot: see [Detach, stop and restore](#sessions) for
what comes back and how an agent resumes its conversation.

## `qoop read` says "nothing is awake"

No tab is awake, so no daemon is running: `qoop` or `qoop wake` starts it. `qoop ls` lists
every space and whether it is awake, asleep or stopped. Commands that act on a terminal never
start a daemon themselves.

## An agent shows the wrong state

`qoop agents explain 3` says what qoop saw: the state, where it came from (the agent's own
hook, or its screen), and which rule matched. Installing the agent's hook
(`qoop hooks install <agent>`) makes the state come from the agent itself. A rule can also
be overridden without a release: see [Supported agents](#agents).

## The keys do nothing inside tmux or screen

Both take their own prefix first. Give qoop another one in
[Configuration](#configuration), for example `prefix = "ctrl-b"` inside `screen`, or keep
qoop's `ctrl-a` and tmux's `ctrl-b` apart.

## No desktop notification appears

`qoop settings` says where notifications go from that terminal (its desktop row), or why
nowhere. The usual fixes are in [Notifications](#notifications).

## Colors look wrong on a light terminal

qoop asks the terminal for its background and follows it. A terminal that does not answer
is taken as dark; set `theme = "light"` in [Configuration](#configuration).

## A killed qoop left my terminal in a mess

Run `qoop reset`: it puts the terminal back from raw mode.

## Does qoop run herdr plugins?

Yes, for the parts of herdr's plugin interface that the plugins we tried use.
`qoop plugin install owner/repo` fetches one and shows what it runs before anything does, and
its actions appear in the palette. Floating popups, moving panes and layout changes are not
supported, so a plugin that needs one installs and then does not do its main job: see
[herdr plugins](#plugins) for the limits and the plugins that were tried.

## Which systems does it run on?

macOS (Apple silicon or Intel) and Linux with glibc 2.17 or newer (x86_64 or arm64), so
CentOS 7 and newer, Debian, Ubuntu and Fedora. Linux needs `curl` and CA certificates, which a
minimal image may lack: [Install](#install) has the line for each. Linux with musl, such as
Alpine, is not supported yet: the install script says so and stops. Use a glibc distribution or
a glibc container.
