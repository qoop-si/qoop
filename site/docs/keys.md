# Keys

Every command is the prefix, then a key. The prefix is `ctrl-a` unless you set another in
[Configuration](#configuration); everything on this page, and every key the interface names
on screen, follows the prefix you chose. `ctrl-a ctrl-a` types a literal `ctrl-a` into the
program.

## Tabs and spaces

| Key | Does |
|---|---|
| `ctrl-a c` | new tab (asks for a name; empty for the program's own) |
| `ctrl-a n`, `ctrl-a p` | next, previous tab |
| `ctrl-a 1` .. `ctrl-a 9` | the nth tab |
| `ctrl-a r` | rename the tab |
| `ctrl-a x` | close the tab; asks first when an agent in it is working, starting or blocked (`Y` closes, any other key keeps it) |
| `ctrl-a w` | new space |
| `ctrl-a s`, `ctrl-a S` | next, previous space |
| `ctrl-a R` | the space's settings: its name and colour |
| `ctrl-a Q` | qass in its own space, or back to where you were; a click on the pet in the column's foot does the same |
| `ctrl-a i` | questions: on qass's screen, qass's questions beside its chat. A new question opens nothing by itself: it lights the questions tab on the rail and the lamp under the pet; `ctrl-a i` (or a click on that tab) brings it up, and the last answer puts it away. In it `j` `k` pick a question, `a` to `d` answer with an option (sent at once; once the picked question is answered elsewhere or ends, none is picked until `j` or `k` picks one), `t` types your own words, `x` puts it away, `enter` opens or folds it, `g` goes to that agent's tab, `tab` gives the chat the keyboard, `esc` closes it. A click on the `questions` count in qass's header does the same |
| `ctrl-a T` | fold: on qass's screen, fold the pane the keyboard is in to its strip, or open the folded one. On an agent's pane, unfold its questions rail: the narrow column at the right of every agent's pane (two agents split in one tab each carry their own), with how many questions the agent waits on (`⠔2`), a mark for each card (`⠔Q3`), and at its foot the task's steps done of all (`2/4`) and its stage. A new question opens nothing by itself: it adds its mark to the rail, and the agent's row in the column shows the same count after its name. Unfolded, the rail is a pane of 52 columns beside the agent, or over the agent when that would leave it under 60 columns, with the keyboard in it; drag its left edge, or press `<` `>` in it for 4 columns less or more, to set its width from 40 columns up to the whole pane, kept for the session. Nothing on a card is cut: a card taller than the pane is read whole in it, `j` `k` scroll it. In it: `1` to `9` answer the open card (once the open card is answered elsewhere or ends, none is open until `j` or `k` picks one), `enter` opens or folds a card, `j` `k` move, `r` types your own words, `q` hands the card to qass to decide, `s` folds or opens the task under the cards, `g` gives the agent the keyboard, `esc` (or `ctrl-a T` again) folds it back |
| `ctrl-a C` | schedules: on qass's screen, the schedules panel beside or under its terminal, with the keyboard in it (again gives the keyboard back). `j` `k` pick a schedule, `enter` goes to its last run, `space` pauses or resumes it, `r` runs it now, `x` then `Y` removes it, `+` opens the form for a new one (when, from presets or a time, which agent, the folder and the prompt, with its first run read back; `tab` moves between the fields, `enter` saves, `esc` leaves the form), `esc` or `tab` goes back to the chat |
| `ctrl-a W` | close the space when it is empty |
| `ctrl-a Z` | sleep, wake: put the tab the keyboard is in to sleep, or wake the sleeping tab it rests on |
| `ctrl-a f` | fold: the focused space's agents fold under its rule, or open again |

## Panes

| Key | Does |
|---|---|
| `ctrl-a v`, `ctrl-a -` | split beside, below |
| `ctrl-a H J K L` | focus the pane to that side |
| `ctrl-a o` | next pane |
| `ctrl-a z` | zoom the pane, or back |
| `ctrl-a X` | take the pane out, keeping it as a tab |
| `ctrl-a e` | resize mode: `h j k l` or arrows move the edge 5%, `H J K L` 20%, `=` equalize, `esc` done |
| `ctrl-a =` | equalize every pane |

## Finding and reading

| Key | Does |
|---|---|
| `ctrl-a space` | find anything: a space, an agent, a tab, an action, an action of an installed [herdr plugin](#plugins) |
| `ctrl-a [` | copy mode: move, select, search the whole history (see [Copy mode](#copy-mode)) |
| `ctrl-a g` | tree or priority: agents grouped by space, or ranked by priority |
| `ctrl-a a` | agents column: the keyboard on it, to move over its rows, open, sleep, search |
| `ctrl-a tab` | needs you: the agent that needs you next |
| `ctrl-a M` | last answer: the focused agent's last answer, read from its transcript, as a page |
| `ctrl-a F` | an agent's focus view: your last prompt, its last turns, one row per tool call |
| `ctrl-a t` | chat: show an agent's conversation instead of its terminal, and back. The terminal keeps running and typing still goes to it. For Claude Code and Codex their own message box stays at the foot of the chat, with its menus, and a screen with no box (a picker, a dialog) shows the terminal; other agents show their terminal while you type. While the agent works, one row over the box says what it does and for how long. The wheel scrolls the chat, and copy mode and the mouse copy the text you see. A prompt waiting for you shows the terminal until it is answered. Remembered per agent program (`claude`, `codex`), so the next tab of that program starts the same way |
| `ctrl-a enter` | chat: open or close the newest group or tool step in view (what it did, then its input and output). A bare `enter` always goes to the program. A click on a step does the same; with shift held the click selects text instead |
| `ctrl-a b` | fold the left column away |

## The rest

| Key | Does |
|---|---|
| `ctrl-a m` | the menu |
| `ctrl-a ?` | every key |
| `ctrl-a d`, `ctrl-q` | detach, leaving everything running |
| `ctrl-a U` | whether an update is waiting, and how it installs |
| `ctrl-a l` | repaint |

A paste of several lines never presses enter in a program that reads bracketed paste, as coding
agents and most shells do, nor in a field of qoop: a reply to a question keeps its lines until
you send it, as one line, and a field of one line joins them with spaces.

## The desktop app

The same prefix, then a key, works in the desktop window, and so do the app's own chords. A
digit, `u` and `esc` act on the Inbox or on a question's card while nothing is being typed. On
an agent's page a digit answers that agent's question card (in the terminal interface a digit
inside an agent's tab goes to the agent itself). `u` is Undo on the Inbox, and on an agent's
page only while an answer for that agent is waiting and the question it was given to is still
up, with the keyboard in the terminal or not: otherwise it is a letter for the terminal.

| Key | Does |
|---|---|
| `⌘J`, `ctrl-a tab` | the agent that needs you next, from any page (a question qass asked, or one about no agent, opens the Inbox instead) |
| `⌘N`, `ctrl-a c` | New agent: what to do, which space and agent, the branch |
| `ctrl-a i` | the Inbox, and back to the page you came from |
| `ctrl-a a` | the keyboard off the terminal and onto the window's controls (`tab` goes round them), and back |
| `ctrl-a D` | what the agent's checkout changed, file by file with its counts, or closed |
| `ctrl-a x` | put away the card of a question that closed |
| `1` .. `9` | answer the focused card with the option of that number (the answer waits 3 seconds) |
| `u` | take back the answer that is waiting: on the Inbox, or on the page of the agent it is for while its question is still up |
| `esc` | leave the Inbox for the page before it |
| `⌘C`, `⌘V` | copy and paste in the terminal |
| `⌘Q` | quit; an answer that is waiting is sent first |

## Mouse

| Do | Does |
|---|---|
| click | focus a tab, a pane, a space or an agent; in a chat, open or close the step you click (shift-click selects over it instead) |
| drag | select, and copy when you let go; scroll while the button is down and the selection runs on, and every row it covers is copied, also rows scrolled out of view |
| drag a divider | resize the panes on either side |
| click a space's `+`, or the tab bar's | a new agent or terminal in that space, in its directory; an agent asks for its name (empty for the agent's own) |
| click the pet at the foot of the column | qass, or back to where you were: the same as `ctrl-a Q` |
| click the `questions` count in qass's header | open or close the questions, the same as `ctrl-a i` |
| click an agent pane's questions rail | unfold it, the same as `ctrl-a T`, the keyboard moving to that agent; in the pane, a click opens a card or picks an answer; drag its left edge to change its width |
| click a space's `⋯` | the space's settings: its name and colour |
| drag the column's edge | widen or narrow the left column, up to half the window |
| shift-drag | select over a program that took the mouse |
| wheel | scroll back through the history |
