# Changelog

## [0.38.0](https://github.com/qoop-si/qoop/compare/v0.37.1...v0.38.0) (2027-01-02)


### New

* **cli:** print the facts a bug report needs ([99d4ea1](https://github.com/qoop-si/qoop/commit/99d4ea164624e8588cdc260fcb6abe22a7d8a032))


### Fixed

* keep a tab's state and session from a nested agent ([7eb703b](https://github.com/qoop-si/qoop/commit/7eb703bc6c7944e8da364f7dc78b980e8f3c3748))
* **schedules:** add a schedule while another disk hangs ([a0147a0](https://github.com/qoop-si/qoop/commit/a0147a04852ba690c06fb7f618cfe5b8a5a654c4))


### Faster

* **agents:** keep a working agent's background count off the watch ([0d17643](https://github.com/qoop-si/qoop/commit/0d17643610cd94d8f4581d3befb5196ba2d6631e))

## [0.37.1](https://github.com/qoop-si/qoop/compare/v0.37.0...v0.37.1) (2027-01-02)


### Fixed

* **agents:** read an unreadable agent command line again ([8ead877](https://github.com/qoop-si/qoop/commit/8ead877c4d51db0216d7efba7c15c0525f8b08df))
* **cli:** end quietly when the reader closes the pipe ([e0499d5](https://github.com/qoop-si/qoop/commit/e0499d52f69f4bb0adceb609e0e99cf2f65e8da5))
* **cli:** install hooks and skills where the agent reads them ([1cd96a5](https://github.com/qoop-si/qoop/commit/1cd96a59094da261fb2a9f0324ee3f3e27e22bea))
* **cli:** note the full path of a config folder from a variable ([7112d09](https://github.com/qoop-si/qoop/commit/7112d0921c19c5b8240376fa643cb6b85043807c))
* **cli:** send the Enter of `qoop send --enter` after the text ([6a1e028](https://github.com/qoop-si/qoop/commit/6a1e0285a3a2ca2495a6944400e5844adde3a5b5))
* **cli:** tell a plugin of a pane opened right after it subscribed ([049cb95](https://github.com/qoop-si/qoop/commit/049cb958c2171c98d91dfb8982c91569df92514b))
* **cli:** uninstall hooks from a config folder named by a variable ([3ac7887](https://github.com/qoop-si/qoop/commit/3ac7887d630f0749e23fdd37833ad497d48e325b))
* **daemon:** give memory back after chats are read ([ca44dd8](https://github.com/qoop-si/qoop/commit/ca44dd82a2f2704b767d8f1355be60b03dd17a0c))
* **daemon:** keep the conversation of an agent killed early ([a2218fb](https://github.com/qoop-si/qoop/commit/a2218fb5777a301fae4375de4a9774ded58845c8))
* **daemon:** save the history of a program that never stops printing ([144b302](https://github.com/qoop-si/qoop/commit/144b3022e9cea7279021f390445b7c47f782d517))
* **daemon:** say how to put a good qoop.db back, move every history ([ad6b8bf](https://github.com/qoop-si/qoop/commit/ad6b8bf72ab6a5a60560ca5a4dcec14966cf4e8d))
* **daemon:** take a paste whole or not at all ([e53194f](https://github.com/qoop-si/qoop/commit/e53194fbf8e831d1234c10ee93045d9ec5558d98))
* **detect:** read an opencode side chat's permission panel ([b2b4727](https://github.com/qoop-si/qoop/commit/b2b47275acc216e53d6b1c97c3c20017a9b36406))
* **idle:** count background shells under a custom status line ([2c35b83](https://github.com/qoop-si/qoop/commit/2c35b83340712c15e2e75c26e9a5f04fb3e81435))
* keep histories of tabs an older qoop.db never held ([cdf2199](https://github.com/qoop-si/qoop/commit/cdf2199fa5f67f8c9bef289a50c493d1dc971ae7))
* name a damaged qoop.db and what to do about it ([6ae605a](https://github.com/qoop-si/qoop/commit/6ae605a089653fdba4dd1bc9dca994900243f5ae))
* **restore:** never bring two tabs back into one conversation ([ad7e425](https://github.com/qoop-si/qoop/commit/ad7e4258a284af157e18f48d1615ed06d5018fb2))
* **terminal:** keep an accent written as its own code point ([fcb4751](https://github.com/qoop-si/qoop/commit/fcb475191cd6d4869e7dbdbe5d5aa17f3a710ba8))
* **tui:** draw only inline pictures from remote tabs ([269810c](https://github.com/qoop-si/qoop/commit/269810c4d569ba0fefc7110aaf8aad0530469a6b))
* **tui:** give two spaces made quickly two names ([8d8c409](https://github.com/qoop-si/qoop/commit/8d8c409552e634799e1f74caed7656797a23a152))
* **tui:** take a paste of several lines as one paste ([38e7dc4](https://github.com/qoop-si/qoop/commit/38e7dc478dd7f28e6f8196ca16184d5691965e2f))


### Faster

* **agents:** print the watch again only for what its readers need ([adaa0b2](https://github.com/qoop-si/qoop/commit/adaa0b2ca3f7ddc48adfa9e459fdfe9960d3fd07))
* **cli:** answer a screen read as soon as the live screen is there ([da1c1a3](https://github.com/qoop-si/qoop/commit/da1c1a3d74a9287da8e9cc3b2a16108a032b7ae5))

## [0.37.0](https://github.com/qoop-si/qoop/compare/v0.36.1...v0.37.0) (2027-01-02)


### New

* **daemon:** say on an agent's row that it asks the person ([75e4663](https://github.com/qoop-si/qoop/commit/75e46631fee8aec8068e6eef6138f2bfa2deaa5c))
* **learn:** learn from what the owner had to ask for ([dde94b3](https://github.com/qoop-si/qoop/commit/dde94b364d31e5e05a1738bf77318a360bf8e6e2))
* **learn:** learn in which situation the owner says a thing ([60ebd5a](https://github.com/qoop-si/qoop/commit/60ebd5a15539abf0fb00502e26463d126e15ec7e))


### Fixed

* **ask:** keep a hand-off when the tab closes ([2371d54](https://github.com/qoop-si/qoop/commit/2371d54eeb5b5e3b0f91e8390180fc4e4894d56d))
* **ask:** keep an agent's question until it is answered ([071f572](https://github.com/qoop-si/qoop/commit/071f5726200b52661a39906e3d96da8c71871ae8))
* **config:** write through a link whose file is not there yet ([52bcc45](https://github.com/qoop-si/qoop/commit/52bcc45b54e5d620b108f8fc1652d1120c3ba744))
* **daemon:** give each terminal a token nobody can guess ([b5ed80a](https://github.com/qoop-si/qoop/commit/b5ed80a0dca7b3c84c03192f811898828912463d))
* **daemon:** keep a healthy link that was quiet for a while ([a1a1ba7](https://github.com/qoop-si/qoop/commit/a1a1ba7981480e83e2747123b1acf41fb87d309d))
* **daemon:** keep a tab blocked while its dialog is on screen ([e1f76e8](https://github.com/qoop-si/qoop/commit/e1f76e8b15ab85a91e74d9001e665c8936d596c9))
* **daemon:** keep saved histories when the store is lost ([c963b8e](https://github.com/qoop-si/qoop/commit/c963b8e35961e692b5727bbcf14d7e354fa82029))
* **daemon:** resume a conversation kept in the tab's own account ([3daa27d](https://github.com/qoop-si/qoop/commit/3daa27dc73ffba22d5f9a79b7b94d788195caed4))
* **history:** find what was typed while the agent worked ([3485255](https://github.com/qoop-si/qoop/commit/3485255a79a6f41a58a3d1bdcb5bf839e4cc4c88))
* **plugin:** keep a plugin's log readable by its owner only ([1e6e1cd](https://github.com/qoop-si/qoop/commit/1e6e1cd23dd2aaca3823898261416866bbdc1f6a))
* **pty:** wait for the command line of a process that just started ([a7f0b32](https://github.com/qoop-si/qoop/commit/a7f0b32e14b228970be5c85a0db4a1c53fb67fa1))
* register descriptors with tokio's sound AsyncFd call ([64866dc](https://github.com/qoop-si/qoop/commit/64866dc8a9ddee02bfb768ca24418f9909e7aecb))
* **remote:** keep the ssh socket private and take a new host key once ([4afdac0](https://github.com/qoop-si/qoop/commit/4afdac09f46127edf0425f60da31ba96242e0eb9))
* **schedule:** keep the report of a run started by hand ([10534fe](https://github.com/qoop-si/qoop/commit/10534fe879b77037dbdf074191cd5ccb0386df6f))
* **task:** give a tick to one of two steps with the same text ([bcda755](https://github.com/qoop-si/qoop/commit/bcda75550234a571016176b1ab60577e4772eb3e))
* **task:** say that no open task is linked ([641f44b](https://github.com/qoop-si/qoop/commit/641f44bb35d700c0f4e0d76602fc8163b3d5e660))
* **tui:** send arrows as application cursor mode asks ([b6019f4](https://github.com/qoop-si/qoop/commit/b6019f499e487dad91d8989baa539db2c4ff4c07))
* **worktree:** refuse before a merge what git would not remove ([94539cc](https://github.com/qoop-si/qoop/commit/94539cc6c579cc82b876d85e2f38bc3b3f43a689))


### Faster

* **daemon:** scan only our own sessions, quiet the agents watch ([f35245a](https://github.com/qoop-si/qoop/commit/f35245a4426b8bf6fb98dd58fe93ac7dec961d8d))
* **daemon:** send calmer screens to another computer's interface ([5054426](https://github.com/qoop-si/qoop/commit/505442661cc733edbadc94fcd81f7dff2f4e4d3a))
* **daemon:** tell a phone of a terminal's picture without its bytes ([a3274a9](https://github.com/qoop-si/qoop/commit/a3274a9985ee9c3694b2fab10ba2377e70fe90d3))
* **history:** read only his sessions, four at a time ([05b890a](https://github.com/qoop-si/qoop/commit/05b890a40e48565ee8457fc1e8b24f55399dfc42))
* **remote:** let a remote fetch its own update ([3b10db4](https://github.com/qoop-si/qoop/commit/3b10db41475e0dcdef9bc33186422fd18b186704))
* **remote:** send fewer packets over the link to a remote ([0ff28f7](https://github.com/qoop-si/qoop/commit/0ff28f7cfc320db062c1630f191195a772470b63))

## [0.36.1](https://github.com/qoop-si/qoop/compare/v0.36.0...v0.36.1) (2027-01-01)


### Fixed

* **daemon:** keep a menu's seal while its countdown ticks ([82d049a](https://github.com/qoop-si/qoop/commit/82d049a7a38905b5c281a3433b95fa7896fd09d1))
* **daemon:** take a bash tab for the shell it is ([84abbc0](https://github.com/qoop-si/qoop/commit/84abbc0b91896d023c0c7c688dd521c71dbec4e7))
* **daemon:** wake a Claude tab in the mode it was left in ([4d345ec](https://github.com/qoop-si/qoop/commit/4d345ec14907f007214a95596b71b9e71b39a145))
* **detect:** read Claude's first screens in a narrow pane ([52c22d1](https://github.com/qoop-si/qoop/commit/52c22d14763301460566b6a5517c7ed4c85a96a6))

## [0.36.0](https://github.com/qoop-si/qoop/compare/v0.35.0...v0.36.0) (2026-12-30)


### New

* **cli:** ship the qoop-move skill ([5810ad4](https://github.com/qoop-si/qoop/commit/5810ad4487fb7643b81d2e64d87b0cc095b86a9e))


### Fixed

* **daemon:** tell a daemon that was cut off from one that was stopped ([3748981](https://github.com/qoop-si/qoop/commit/374898195256dff818e0cef41210178f9eec03ed))

## [0.35.0](https://github.com/qoop-si/qoop/compare/v0.34.0...v0.35.0) (2026-12-28)


### New

* **remote:** run qass on another computer, lighten remote links ([7576522](https://github.com/qoop-si/qoop/commit/75765223ac254b8cef7966d8d1fc5c325d22f7dd))


### Fixed

* **remote:** compress remote links again and hear a computer that was asleep ([7576522](https://github.com/qoop-si/qoop/commit/75765223ac254b8cef7966d8d1fc5c325d22f7dd))
* **tui:** list a space made by qass, the CLI or another window at once ([7576522](https://github.com/qoop-si/qoop/commit/75765223ac254b8cef7966d8d1fc5c325d22f7dd))

## [0.34.0](https://github.com/qoop-si/qoop/compare/v0.33.7...v0.34.0) (2026-12-23)


### New

* **tui:** keep the message box and a live row under the chat view ([a528343](https://github.com/qoop-si/qoop/commit/a528343ea7a408bf64ce743de4185e757582e301)), closes [#297](https://github.com/qoop-si/qoop/issues/297)


### Fixed

* **chat:** give call-started records no row ([65890ed](https://github.com/qoop-si/qoop/commit/65890ed244661b7d1d85a111d8108a8977967c61))
* **chat:** give declined-call records no row ([3ab5ec2](https://github.com/qoop-si/qoop/commit/3ab5ec276444da93775ab1981c2125efc497a8c7))

## [0.33.7](https://github.com/qoop-si/qoop/compare/v0.33.6...v0.33.7) (2026-12-22)


### Fixed

* **notch:** start the notch at once after an update ([7c8ab80](https://github.com/qoop-si/qoop/commit/7c8ab80e148a1d1f3f768bf8536683978224b38d))

## [0.33.6](https://github.com/qoop-si/qoop/compare/v0.33.5...v0.33.6) (2026-12-22)


### Fixed

* **runtime:** count sub-agents beside other background jobs once ([9be66c0](https://github.com/qoop-si/qoop/commit/9be66c0f2cf4c00ae4b57f019bf3bd385a186266))
* **task:** let an own repo release and deploy without asking ([e4ad1f5](https://github.com/qoop-si/qoop/commit/e4ad1f5d6d490b9a82fb3cd782f008aaf2dc4d1b))

## [0.33.5](https://github.com/qoop-si/qoop/compare/v0.33.4...v0.33.5) (2026-12-20)


### Fixed

* **domain:** name agy-swap running Antigravity CLI as antigravity ([31a9827](https://github.com/qoop-si/qoop/commit/31a9827a860bad7c871f3e1dd063f022c16dc22f))

## [0.33.4](https://github.com/qoop-si/qoop/compare/v0.33.3...v0.33.4) (2026-12-20)


### Fixed

* **detect:** read Antigravity's needs-you counter and background tasks ([69ee26c](https://github.com/qoop-si/qoop/commit/69ee26cfffb020ba5ddf0039131a90e5652244d1))

## [0.33.3](https://github.com/qoop-si/qoop/compare/v0.33.2...v0.33.3) (2026-12-19)


### Fixed

* **detect:** read Claude Code 2.1.353's folder trust question ([e16a049](https://github.com/qoop-si/qoop/commit/e16a049d6172134ef1a61af8d5859a1cb7f766ee))

## [0.33.2](https://github.com/qoop-si/qoop/compare/v0.33.1...v0.33.2) (2026-12-18)


### Fixed

* **runtime:** read Claude's background panel while a row is selected ([0ecacb4](https://github.com/qoop-si/qoop/commit/0ecacb41b15f2a715821e4a72f9fa3c6d2ed843a))

## [0.33.1](https://github.com/qoop-si/qoop/compare/v0.33.0...v0.33.1) (2026-12-17)


### Fixed

* **qass:** notice an agent waiting on what never comes ([2dbbc41](https://github.com/qoop-si/qoop/commit/2dbbc4119d093feb0de96a6f27b70224c4333a8e))
* **runtime:** read opencode media jobs and Claude's stopped sub-agents ([7a90261](https://github.com/qoop-si/qoop/commit/7a902613c3f9fb87c03a5d9ed96888e83eea6b10))
* **tui:** name a waiting agent by its conversation in the footer ([53a5a97](https://github.com/qoop-si/qoop/commit/53a5a97f449407fe04d080efbcc72d5724be5528))
* **tui:** open agent tabs in the terminal again ([986d123](https://github.com/qoop-si/qoop/commit/986d123483ec59bbbf6219cfe954ccc6509712f6))

## [0.33.0](https://github.com/qoop-si/qoop/compare/v0.32.0...v0.33.0) (2026-12-14)


### New

* answer Grok Build, Crush and Kiro permission prompts from qoop ([dc95b7d](https://github.com/qoop-si/qoop/commit/dc95b7d1ecf781346e1ad75538eab40112d4674e))
* **desktop:** draw Claude Code, Codex, OpenCode and Gemini CLI in their original logos ([b564663](https://github.com/qoop-si/qoop/commit/b564663e4e02eb834af535ee2b6be31a6eac00ab))
* **desktop:** open on the Inbox and draw each agent on one line ([6b75f41](https://github.com/qoop-si/qoop/commit/6b75f4173a920ae433386cd90969015088683c8b))
* open agents in a default view and send with Cmd-Enter ([d657dde](https://github.com/qoop-si/qoop/commit/d657ddebc48d25463edfb69efda0424c0aaf5718))
* support Antigravity CLI, Pi, Grok Build, Crush and Kiro CLI ([89f1749](https://github.com/qoop-si/qoop/commit/89f1749b6853185e40a8c90f409c2824efc38e81))

## [0.32.0](https://github.com/qoop-si/qoop/compare/v0.31.0...v0.32.0) (2026-12-13)


### New

* **desktop:** neutral black and white palette ([a6ef34f](https://github.com/qoop-si/qoop/commit/a6ef34f20c2f6eace8b06d440fcfaee7a0d1f1e3))
* **learn:** send items that need the owner's word as cards ([e04ce91](https://github.com/qoop-si/qoop/commit/e04ce91ad0a243a4a17ae22b9704a130c87021d1))

## [0.31.0](https://github.com/qoop-si/qoop/compare/v0.30.0...v0.31.0) (2026-12-13)


### New

* **qass:** learn from the owner's words to qass, notes per space ([b10faaf](https://github.com/qoop-si/qoop/commit/b10faafa64084599fadde5444538d3d17be2db2c))
* **qass:** qass tells the owner's phone when its work is done ([dfd0b9f](https://github.com/qoop-si/qoop/commit/dfd0b9f14163ce2abfa816e95a16ce48137d5576))


### Fixed

* **asks:** a card names its tab's space, asleep or closed too ([d6f3fc3](https://github.com/qoop-si/qoop/commit/d6f3fc3e0e2e3c3a7b4d26cb08bc9d88402daa60))
* **learn:** let the nightly run measure the files it caps ([57b42cf](https://github.com/qoop-si/qoop/commit/57b42cf29a1b0dbdd91761293d8fb804eb5afa37))
* **qass:** match combining marks by code point in the notes slug ([89f5381](https://github.com/qoop-si/qoop/commit/89f5381a5f1a9c620fe7968e6e683ce694fd5d5f))
* **runtime:** count background work in the footers Claude and opencode draw now ([a95ec82](https://github.com/qoop-si/qoop/commit/a95ec829211ec6ce02fff1a0ebf337aeacaefa87))
* **runtime:** count claude's generic "N background tasks" footer kind ([aeaf688](https://github.com/qoop-si/qoop/commit/aeaf68899e6c9b666b6cd24dc61d4285c714851e))
* **runtime:** count Codex's background terminals and Gemini's background shells ([659e8d0](https://github.com/qoop-si/qoop/commit/659e8d0fd34451edc65470bd96603ef0dc30ec7f))
* **runtime:** keep a codex tab with background terminals awake ([513c7c0](https://github.com/qoop-si/qoop/commit/513c7c0ddc35e846aa7bb8ef3a6da4ff13259965))
* **runtime:** read codex's terminal count only from its footer ([7e044ea](https://github.com/qoop-si/qoop/commit/7e044ea0a325511615b16ec95ab4a277d811a240))
* **skills:** tell workers to use their own sub-agents, not new qoop tabs ([b6e23c9](https://github.com/qoop-si/qoop/commit/b6e23c9184d7c4a979ec0117679dbe3129ef2e0d))
* **tui:** background work wears the working mark ([50c55df](https://github.com/qoop-si/qoop/commit/50c55df827b91eeb25efef7cf6960b2e96bd84c4))

## [0.30.0](https://github.com/qoop-si/qoop/compare/v0.29.0...v0.30.0) (2026-12-12)


### New

* **cli:** park an agent until a time or until its usage limit lifts ([219fe7d](https://github.com/qoop-si/qoop/commit/219fe7d82e3b56badbcae6a08d59c2e9b03b8978))
* close mark on every pane of a split tab ([f94159d](https://github.com/qoop-si/qoop/commit/f94159d47430e93c8894b27818a3752618561409))
* **hooks:** a failed turn says why ([e8a8fe3](https://github.com/qoop-si/qoop/commit/e8a8fe3e679a4305405d3ced4963a286ef59f9ed))
* **qass:** cheap transcript reads, one-table sweeps, a time limit on remote calls ([48de8c2](https://github.com/qoop-si/qoop/commit/48de8c2700adcb9d63555c4cac417f57f4ccff8e))
* **qass:** hand long work to qass's own background sub-agents ([20406d9](https://github.com/qoop-si/qoop/commit/20406d98e54ae030316b02f70edc047f5629268d))
* **runtime:** a killed agent leaves its tab marked, and `qoop wake --tab` resumes it ([72bcf8d](https://github.com/qoop-si/qoop/commit/72bcf8dfd36c0ec47c47dd2ca887a8175eb032a2))
* **runtime:** a resumed agent keeps its permission flag and account, and a kill survives a live restart ([e240522](https://github.com/qoop-si/qoop/commit/e2405228c7c8cc6657d9e6a37c7a6003cca1c503))
* **runtime:** launch flags survive a reboot or crash, and a running agent can still be seen killed after a live restart ([1120cbb](https://github.com/qoop-si/qoop/commit/1120cbbde309c7c49bff9c65f53c0577b9deee68))
* **runtime:** put idle tabs to sleep after 30 minutes by default ([57ce9f7](https://github.com/qoop-si/qoop/commit/57ce9f764fb17ef5cf6ddbd999418f382525629a))
* **runtime:** warn when the disk or memory runs out ([3e783e2](https://github.com/qoop-si/qoop/commit/3e783e23ec6c7a2643097453a432d7ebad365379))
* **tui:** say which step of the hub link failed on an offline click ([bf75b19](https://github.com/qoop-si/qoop/commit/bf75b197be356022c23ff2aea3ac18d661b1e28e))


### Fixed

* **cli:** an update's wait keeps what its finished looks saw, not the last cut-off one ([301b8ff](https://github.com/qoop-si/qoop/commit/301b8ff207445e75be7ab66a07177a62f339e7df))
* **qass:** keep a handled remote rest quiet in the watcher ([0a5316a](https://github.com/qoop-si/qoop/commit/0a5316ae36575c6d09c3fa339c1f010ff089a961))
* **qass:** say a menu still up once per seal in the watcher ([4cdd4aa](https://github.com/qoop-si/qoop/commit/4cdd4aa7dc2a86d79d8a582a01e96859e1dde5f9))
* **runtime:** a failed turn keeps its reason when the screen redraws ([503a9f1](https://github.com/qoop-si/qoop/commit/503a9f1258dc1a3dc2383eca7383deb438121f66))
* **runtime:** a look that finds an agent marks the running command as its ([2b489f5](https://github.com/qoop-si/qoop/commit/2b489f5bd59aa921affcbff9f2028a1c7b27d073))
* **runtime:** a resume is typed once, only for a known conversation, and a wake of nothing still fails ([c1c2557](https://github.com/qoop-si/qoop/commit/c1c255792aa887b6c6fc2ac0b85e68270d61fbe3))
* **runtime:** a schedule write that lands during a look is looked at next ([95647e6](https://github.com/qoop-si/qoop/commit/95647e66778599d7411b8f6951f38ab80dd3f177))
* **runtime:** a sleep asked for by hand ends the tab's background jobs ([c9a0553](https://github.com/qoop-si/qoop/commit/c9a05537c7e5130fbe189a105a5b133535c92cab))
* **runtime:** an exec the relook already read is not minted as a second generation ([912553a](https://github.com/qoop-si/qoop/commit/912553ac1b99e4161e8828f4fab81c7ee1164eb8))
* **runtime:** know a cargo build directory by cargo's mark, not its name ([6e5a089](https://github.com/qoop-si/qoop/commit/6e5a089acc6f7938148cbafd341144c1d9e767d1))
* **runtime:** read an identity from one program and record that program ([fde50f8](https://github.com/qoop-si/qoop/commit/fde50f8f7a0faaeff5599c279cef8069f8f2cd59))
* **runtime:** the memory warning names no agent ([3bca7b9](https://github.com/qoop-si/qoop/commit/3bca7b9b3e2b7903b2ad15acf0e5085bd14852bf))
* **tui:** an offline click on a stale hub state says the bridge stopped ([ec109a8](https://github.com/qoop-si/qoop/commit/ec109a80a999398a5be4ec33623c0eb778779d45))
* **tui:** keep the close question through the release of the click that asked ([915bf72](https://github.com/qoop-si/qoop/commit/915bf72eb1bdb7f4029660e2bc83c19bb3e4c8da))

## [0.29.0](https://github.com/qoop-si/qoop/compare/v0.28.1...v0.29.0) (2026-12-11)


### New

* **desktop:** list and search earlier chats in New agent ([4dbb27d](https://github.com/qoop-si/qoop/commit/4dbb27d47969d5d477b52a6628cc363527105b4f))
* **desktop:** rename an agent's conversation from its page ([350ceee](https://github.com/qoop-si/qoop/commit/350ceee136e95bce3e8b131b5f260043901b87ad))
* **runtime:** tell an agent which background jobs a restart ended ([a7e0451](https://github.com/qoop-si/qoop/commit/a7e0451f881827cb55be5237381f329b72cf6e1e))
* **tui:** search earlier conversations by first message and branch ([f048d67](https://github.com/qoop-si/qoop/commit/f048d67047f060426bffa07dc7b80fb8350a1fb5))


### Fixed

* **store:** writes wait out another writer's lock ([6e5aaeb](https://github.com/qoop-si/qoop/commit/6e5aaebd65128beeaf5f7fc2d6d47f8705202943))


### Faster

* **cli:** a watch waits 3 s for a daemon that just dropped before saying it is gone ([3fb7d18](https://github.com/qoop-si/qoop/commit/3fb7d185c9760dbdf196f4ccf6705d92993db1c9))
* **qass:** compact at 300k tokens and keep its start under the hook limit ([edf591c](https://github.com/qoop-si/qoop/commit/edf591c89d8b55ad737b5a30bed00fdaf456535f))
* **qass:** hold an idle agent until none of its background jobs run ([72a2e8e](https://github.com/qoop-si/qoop/commit/72a2e8ed5a3080e7afb3d7821ad8832d7793948a))

## [0.28.1](https://github.com/qoop-si/qoop/compare/v0.28.0...v0.28.1) (2026-12-08)


### Fixed

* **desktop:** a failed agent's Inbox card can be answered ([351fccc](https://github.com/qoop-si/qoop/commit/351fccc7e882974a93e59fccaa525d3a229bf1d6))
* **desktop:** read a failure row without drawing unmeasured glyphs ([77f6f2a](https://github.com/qoop-si/qoop/commit/77f6f2a6b34d7dd3cc3049062760e83412e0d5f5))
* **runtime:** a sidebar rename reaches the agent's own session name ([4d2e0ee](https://github.com/qoop-si/qoop/commit/4d2e0ee0a75c7984c1505b513c05ac40cd4a757e))
* **tui:** keep the New agent search and its pick in step ([7c6251b](https://github.com/qoop-si/qoop/commit/7c6251b257bb8e0b0b8fc43d554e5ed801bdc2a8))
* **tui:** list every earlier conversation in New agent and search them ([88cc246](https://github.com/qoop-si/qoop/commit/88cc24662bf68879b303982f90d6f3e04edef4d9))

## [0.28.0](https://github.com/qoop-si/qoop/compare/v0.27.0...v0.28.0) (2026-12-07)


### New

* **runtime:** show an agent's menu to the phone bridge's watcher ([630431e](https://github.com/qoop-si/qoop/commit/630431ee997339df19cbd9bc6ad4c014ba467051))


### Fixed

* **runtime:** tell every client when a sleeping tab is closed ([ca9af77](https://github.com/qoop-si/qoop/commit/ca9af7740bb8079c338c459279ab160c83b07869))
* **schedule:** keep a run open while its agent says it goes on ([eae12d1](https://github.com/qoop-si/qoop/commit/eae12d1773569a7db8a4d5b6741095b6b098696b))

## [0.27.0](https://github.com/qoop-si/qoop/compare/v0.26.0...v0.27.0) (2026-12-06)


### New

* **schedule:** a finished run closes the tab it opened ([5c74917](https://github.com/qoop-si/qoop/commit/5c74917f40ccb5074f359137936ab1b9bfcb57c9))


### Fixed

* **parsed:** hide harness bookkeeping records from the chat ([9addfe2](https://github.com/qoop-si/qoop/commit/9addfe22370e143f2a13ce3e1074cc01f4159d11))
* **parsed:** show a file outside the session by its absolute path ([c9f01c7](https://github.com/qoop-si/qoop/commit/c9f01c7f2381ca1baf45261c3821b8e558373d00))

## [0.26.0](https://github.com/qoop-si/qoop/compare/v0.25.1...v0.26.0) (2026-12-05)


### New

* name agents by space and name, as links that open their tab ([9fad75b](https://github.com/qoop-si/qoop/commit/9fad75bb12913108784144531233366642dcb33c))


### Fixed

* **asks:** putting a wait's card away puts the wait away too ([ffa9d08](https://github.com/qoop-si/qoop/commit/ffa9d08e249f534106f767885d7accfc10fdce17))
* **inbox:** name a remote agent and its machine on its card ([e449153](https://github.com/qoop-si/qoop/commit/e4491531899b8db8884993c60586de52054e3f98))

## [0.25.1](https://github.com/qoop-si/qoop/compare/v0.25.0...v0.25.1) (2026-12-03)


### Fixed

* **tui:** fit the calm inks and the settings page to the background ([2db3781](https://github.com/qoop-si/qoop/commit/2db3781c66b8844c75bbcc2013bdadc25ccc6901))
* **tui:** keep the page's fit through a light or dark switch ([30cbce2](https://github.com/qoop-si/qoop/commit/30cbce222a9d81c5d2075ab4781ee62ef8b31b7d))

## [0.25.0](https://github.com/qoop-si/qoop/compare/v0.24.0...v0.25.0) (2026-12-03)


### New

* **desktop:** agent rows say their whole title, state and age ([1d3c763](https://github.com/qoop-si/qoop/commit/1d3c7631edfc7f77e696a350594632c5282cea06))
* **desktop:** Cmd-K Go to palette ([037c9cf](https://github.com/qoop-si/qoop/commit/037c9cf9174a21e48e418cafe80b1dad849fb65e))
* **desktop:** Home with Needs you, Failed and keys on the card ([da4e8bd](https://github.com/qoop-si/qoop/commit/da4e8bda6b0b961ce6d604f713ee039748e21653))
* **desktop:** qass block, Go to and page tabs at the top of the column ([79b420d](https://github.com/qoop-si/qoop/commit/79b420daa17146165feafe398d0f8d8d78c7e543))
* **desktop:** the agent page answers in an Answer panel under the terminal ([1d16f82](https://github.com/qoop-si/qoop/commit/1d16f824806d8d2fe166e93dbf50b618a57c3eaa))
* **schedules:** send a schedule's runs to a named agent's tab ([02111eb](https://github.com/qoop-si/qoop/commit/02111eb6b58c75faecdeb6d537154a9a700ff575))
* **update:** the update timer brings saved remotes along ([adff1bb](https://github.com/qoop-si/qoop/commit/adff1bb3cc8cbb10e6dc638c0026d88564ef0d49))


### Fixed

* **desktop:** a window that cannot reach the daemon says why ([707a42d](https://github.com/qoop-si/qoop/commit/707a42d1cc437418d27d378ba04850608381fbe7))
* **desktop:** column counts, long computer names and Retry ([47fb0ee](https://github.com/qoop-si/qoop/commit/47fb0ee1b6a04304ad57ff8bdb3aa1cc15e4b0fb))
* **desktop:** Go to keeps every key and lands on the right card ([f406c58](https://github.com/qoop-si/qoop/commit/f406c58bf070afe93705d890d211b5885fbfc5b6))
* **desktop:** Home's keys and Try again never act on the wrong thing ([6383d0f](https://github.com/qoop-si/qoop/commit/6383d0f5ce6d5a0997a20fcb42406131a4805f88))
* **desktop:** sheets block clicks and answers keep the agent's numbers ([be2a099](https://github.com/qoop-si/qoop/commit/be2a099043aff9706c996a7dcf86faff2358fed7))
* **desktop:** the Answer panel never answers twice or eats the terminal's keys ([fbb0054](https://github.com/qoop-si/qoop/commit/fbb005405afc9b2d22115fc7fafe4a7761beef7b))
* **schedules:** put off a run due in a dark wake on battery ([0e483bb](https://github.com/qoop-si/qoop/commit/0e483bba187563fe2f0f0b751bba83e53ba8176c))
* **tui:** fit the dark greys to the terminal's own background ([183d565](https://github.com/qoop-si/qoop/commit/183d56526a20e11564967a33c9e1a533d45c8b14))

## [0.24.0](https://github.com/qoop-si/qoop/compare/v0.23.2...v0.24.0) (2026-12-01)


### New

* **desktop:** home page, terminal mouse, one-line strips, computers in the column ([bf0d100](https://github.com/qoop-si/qoop/commit/bf0d100a6080156abf5cb81938e626d8b230bd92))
* **inbox:** Done on failed agents and dialogs too ([a2865fa](https://github.com/qoop-si/qoop/commit/a2865fac36b5db4584badf1291703e44c23b1c77))

## [0.23.2](https://github.com/qoop-si/qoop/compare/v0.23.1...v0.23.2) (2026-12-01)


### Fixed

* **worktree:** one git worktree add at a time per repository ([1c90288](https://github.com/qoop-si/qoop/commit/1c90288f50062d3e46a0a49d8ebff8b267f68a96))

## [0.23.1](https://github.com/qoop-si/qoop/compare/v0.23.0...v0.23.1) (2026-11-30)


### Fixed

* a sleep started anywhere no longer blinks the tab out ([fdb221c](https://github.com/qoop-si/qoop/commit/fdb221ce6d442379aa99293505c99b5688eb6b30))

## [0.23.0](https://github.com/qoop-si/qoop/compare/v0.22.1...v0.23.0) (2026-11-30)


### New

* **inbox:** Done puts a wait away until the agent acts ([b8335a0](https://github.com/qoop-si/qoop/commit/b8335a08b33d5ebe985eee0b9aaeb421c81e0ed6))


### Fixed

* **desktop:** name agents by their title, computers out of the column ([97d2b09](https://github.com/qoop-si/qoop/commit/97d2b092ae9df54683532bce8a36df9bbba40004))
* **schedule:** hold the Mac awake while a run or an agent is working ([bc4b0d7](https://github.com/qoop-si/qoop/commit/bc4b0d7c8db211ffdccc5c39ed88b36452cb40c5))
* **schedule:** look at the start of a wake, not three wakes later ([2c0fda0](https://github.com/qoop-si/qoop/commit/2c0fda0263b64d810b8f028c84e4c77c8b9ce9b7))
* **tui:** sidebar rows keep their place when a tab sleeps or wakes ([d93d90d](https://github.com/qoop-si/qoop/commit/d93d90d223ecac1320ac19fa54e27944d2ce55a1))

## [0.22.1](https://github.com/qoop-si/qoop/compare/v0.22.0...v0.22.1) (2026-11-28)


### Fixed

* **runtime:** a move that missed its store deadline no longer lands later ([3d8c4ab](https://github.com/qoop-si/qoop/commit/3d8c4abd9166478bb4699259ffa52a0a46adb6c4))
* **schedule:** a run whose agent failed ends, so later slots start ([90f3b5a](https://github.com/qoop-si/qoop/commit/90f3b5a3df256e412d480e6fcb2fd46c5f9029de))
* **skills:** the learning run stops instead of closing its own tab ([f0dc164](https://github.com/qoop-si/qoop/commit/f0dc164159fe9f1fb744e977996869975b4952be)), closes [#185](https://github.com/qoop-si/qoop/issues/185)
* **tui:** a drop in another space needs a real drag, and every move is logged ([06f56ba](https://github.com/qoop-si/qoop/commit/06f56bab6890564d7ff83ce20feb4ac892beafdd))

## [0.22.0](https://github.com/qoop-si/qoop/compare/v0.21.2...v0.22.0) (2026-11-26)


### ⚠ BREAKING CHANGES

* **desktop:** the agent page's side panel is gone (its text is in the card under the terminal); the task strip and review are drawers; the qass page is a ledger and qass's terminal is in the chat drawer's Terminal tab; the Type into qass chips, the header Watching switch and the Handled for you today card are gone; New work is now New agent and Start waits to land on the agent; the Inbox has a Needs you and Board segment.
* **desktop:** Home, the top bar, the status line, the key hints, the Inbox right panel and the corner note are gone; the window opens on the Inbox; Let qass take these N is gone and Let qass handle it is Hand to qass; every pick waits 3 s with Undo; ctrl-a i opens the Inbox page and toggles back, ctrl-a tab is next waiting, ctrl-a x only dismisses a closed card; cmd-J and cmd-N are app keys and never reach a terminal; Schedules is reached from the qass page and Settings from the gear.
* **tui:** ctrl-a Q is the ledger, not qass's terminal (t in it opens the terminal); ctrl-a T and ctrl-a C are gone; the framed qass screen, its board tile, questions column, rail and clock panel are gone; schedules are read only in the TUI (qoop schedule changes them); qoop qass opens no board pane.
* **tui:** the column opens on the Priority list (ctrl-a g shows the tree); the seven-tab strip, its nothing-needs-you line and the per-row card marks are gone; the per-pane questions rail, ctrl-a T on an agent pane and its s, q, <, > keys are gone; each local agent pane gains the rail's columns and gives 2 rows to the line, so every pane reflows once on the first start.
* **tui:** digits in the Inbox wait 3 s before sending (u undoes, enter sends now); ctrl-a i opens the Inbox from every tab; the a-d answer keys and t are replaced by 1-9 and r; ctrl-a tab visits only what is counted, oldest first, never unread done; below 100 columns opening the Inbox folds the agents column; a question handed to qass no longer notes or bells; the palette's needs-you section leaves handed questions out.

### New

* **desktop:** agent page, New agent, a qass page and the Board ([3a1e161](https://github.com/qoop-si/qoop/commit/3a1e161401d0b60ca1d213a99147a9e656b7efcb))
* **desktop:** agents by space or priority, a state filter, spaces to manage ([9013d95](https://github.com/qoop-si/qoop/commit/9013d954244f2fd957e2536a04e8aacaf15dc9bd))
* **desktop:** the agent page panel with other agents' questions ([0317e93](https://github.com/qoop-si/qoop/commit/0317e93582416599ee96e4a756dabdf345098a2b))
* **desktop:** the Inbox as home, a sidebar and the shared answer rules ([56636e2](https://github.com/qoop-si/qoop/commit/56636e2a7a2776d435da2f4b7c5ce3bffea2c7e9))
* **desktop:** the Inbox reads like mail ([e9cd9de](https://github.com/qoop-si/qoop/commit/e9cd9de8617908aa6497ed493dcc6958735ff91c))
* **desktop:** top band, qass-first column and the Board page ([573e3c6](https://github.com/qoop-si/qoop/commit/573e3c655b31127aec55fe855522a505aed601f4))
* **qass:** a voice the owner picks for what qass says ([a400648](https://github.com/qoop-si/qoop/commit/a400648c36c61c251c54ab1be13220a4d5e09e8e))
* **schedules:** cancel the next run and mark a schedule complete ([b3470be](https://github.com/qoop-si/qoop/commit/b3470be1c290833a73f79b5517a80a9043efd233))
* **tui:** a Priority left column and one line under each agent ([8f5c2a0](https://github.com/qoop-si/qoop/commit/8f5c2a022d790c712e8d61bbe147e43d71f911fe))
* **tui:** a qass ledger, the Board in the Inbox and a computer screen ([386231d](https://github.com/qoop-si/qoop/commit/386231d54a3b44df7f837a79cad98003629c1cd9))
* **tui:** an Inbox pane on ctrl-a i, answers held 3 s with undo ([81c8e44](https://github.com/qoop-si/qoop/commit/81c8e447fadf51387ff55eb0214fb0f1ced8f000))
* **tui:** qass at full height, a right column for board and lists ([131bb93](https://github.com/qoop-si/qoop/commit/131bb93a914b0c526ba22f34d9c3c92b14d240da))


### Fixed

* **asks:** every inbox draft carries options; a status turn opens none ([e200304](https://github.com/qoop-si/qoop/commit/e20030427f14ac6a4b73b97eb066270f0f97d671))
* **board:** the board page reads on the dark pane in a light theme ([b917785](https://github.com/qoop-si/qoop/commit/b9177853e90a55603f7f01ccaae2491d18a1767a))
* **cli:** onboarding names the ledger's Start key for qass ([576ce92](https://github.com/qoop-si/qoop/commit/576ce928a9aa4280ac6b286971fab31fad4384b8))
* **cli:** the watch counts a hand to qass as the Inbox does ([ba616e1](https://github.com/qoop-si/qoop/commit/ba616e1bed0c230f9f3865ccfa2e8bf2ce59218f))
* **desktop:** keep the terminal and the card whole while an answer is held ([03f5cde](https://github.com/qoop-si/qoop/commit/03f5cde48776e50126908986d6d2398edee371ab))
* **desktop:** qass's pick on its own line, no empty default, a cog ([c3a9b19](https://github.com/qoop-si/qoop/commit/c3a9b19626053b924da52167bb834990abbe93b4))
* **desktop:** qass's place opens qass's own agent page again ([eedbd92](https://github.com/qoop-si/qoop/commit/eedbd92f81fe50d45440b6ed3c62c4fe6d408e08))
* **desktop:** Shift+Enter makes a new line, status marks move ([64a5382](https://github.com/qoop-si/qoop/commit/64a5382f1f41d586a5e884f26a4c96dc032ea3d9))
* **desktop:** the voice setting folds to one row, built on macOS only ([fa6e44f](https://github.com/qoop-si/qoop/commit/fa6e44fdb561071695179db7fe93f2fc1a2df612))
* hold answers safely across pastes, reconnects and other clients ([9acfe84](https://github.com/qoop-si/qoop/commit/9acfe8440ca05d01c3c0f0cf70581b1a842ae2aa))
* **notch:** count agents as the Inbox does and point to qass's questions ([689ccdc](https://github.com/qoop-si/qoop/commit/689ccdcc220bef51cd738f2f278e82a1c703928b))
* **qass:** take back the board left beside qass's ended agent ([40517ab](https://github.com/qoop-si/qoop/commit/40517aba32ec8c620603a37f26821cecfbc20aa4))
* **runtime:** only an unsent draft holds a tab against a write ([03f0bcc](https://github.com/qoop-si/qoop/commit/03f0bccbf46fa43da5d600aa4b813d5a973bdccd))
* **tui:** close qass's column on an entry before its space is listed ([20bbd2c](https://github.com/qoop-si/qoop/commit/20bbd2cdeadf139b88e5cab709b3bd2da2a0531b))
* **tui:** put the terminal interface back as it was before the v3 redesign ([1f2c19e](https://github.com/qoop-si/qoop/commit/1f2c19e14cdd991b0790db468d5c166445f0065e))
* **tui:** show names whole in the tree, tabs, menus and notices ([018e5bc](https://github.com/qoop-si/qoop/commit/018e5bc570ec8b9e64d6f6ebccd93e682826ebb6))
* **tui:** whole card options, a clear pick after a card goes, plan cards ([22f06e7](https://github.com/qoop-si/qoop/commit/22f06e7cf454cc9ad0c5e0bfe558dc8199c3e7e2))

## [0.21.2](https://github.com/qoop-si/qoop/compare/v0.21.1...v0.21.2) (2026-11-24)


### Fixed

* **desktop:** send the macOS word and line keys to the terminal ([8457bde](https://github.com/qoop-si/qoop/commit/8457bdefe7c49a898c04f8177f0790801480ab14))
* **desktop:** wrap the text field and move it by word ([a6e6826](https://github.com/qoop-si/qoop/commit/a6e6826c1b1f8a435fac97dde6967d9e901b4c84))
* **detect:** a Claude Code startup that could not connect retries itself ([2b64f28](https://github.com/qoop-si/qoop/commit/2b64f282b6efe8bd00a755648f76fc9f42d3539f))
* **runtime:** a person's key in an interface takes the terminal's size ([621b867](https://github.com/qoop-si/qoop/commit/621b867d848cacc7f407b0da9cf3f8ccac87f47a))
* **runtime:** an agent can park itself with qoop park, from inside its turn ([983da4f](https://github.com/qoop-si/qoop/commit/983da4f5d547462a360f002f70dea925d4a0e910))

## [0.21.1](https://github.com/qoop-si/qoop/compare/v0.21.0...v0.21.1) (2026-11-20)


### Fixed

* **desktop:** keep terminal scrollback asking after drops and bursts ([32bcddc](https://github.com/qoop-si/qoop/commit/32bcddc109f111ee212cc2528360c8329a1bc2e4))
* **desktop:** smooth scrolling in debug builds and the terminal ([0061bde](https://github.com/qoop-si/qoop/commit/0061bde1672b66f35eb82a7e44c1c8afc7f783ee))
* **tui:** a pane's rail follows its agent's focus and tab ([ce452af](https://github.com/qoop-si/qoop/commit/ce452af2b33eccf1b1b9cd224ddcd75e762172da))
* **tui:** drag or step an agent pane's questions pane to its width ([d079c90](https://github.com/qoop-si/qoop/commit/d079c906af6f2f9dfd9d4376d56cac75c65caf1e))
* **tui:** each agent pane carries its own questions rail ([f02c5e8](https://github.com/qoop-si/qoop/commit/f02c5e8c6e8f51505cfe09c283775944a594e759))
* **tui:** the questions pane never cuts a card's words ([7cf9ad4](https://github.com/qoop-si/qoop/commit/7cf9ad4c052b6fa497bb42555c9b3ed5569dd035))
* **tui:** the task part and the reply box never cut their words ([c1eddf5](https://github.com/qoop-si/qoop/commit/c1eddf5968db39ddb7c28e527886c449927f8e65))

## [0.21.0](https://github.com/qoop-si/qoop/compare/v0.20.0...v0.21.0) (2026-11-19)


### New

* **desktop:** spaces in the sidebar on every page with machine state ([68df636](https://github.com/qoop-si/qoop/commit/68df63675c4203f0dc291ef08f3ba198663501b8))
* **qass:** This Mac's qass takes remote agents' questions ([81fe1ed](https://github.com/qoop-si/qoop/commit/81fe1ed5a854d9c948126acf4ecbcf5f95e14317))


### Fixed

* **desktop:** a qass card's hand-off follows the one qass rule ([fdc02a7](https://github.com/qoop-si/qoop/commit/fdc02a7622c6ec3326d914025dd6b40cf0714b28))
* **desktop:** a sheet's Cancel and Save stay in view ([16f3b6a](https://github.com/qoop-si/qoop/commit/16f3b6add4d94f5bceea284e34afa68a1f79c3cd))
* **desktop:** hand rules per machine, focus stays in the Inbox ([3390e36](https://github.com/qoop-si/qoop/commit/3390e3616b95083c24b766e20a6c5a27a013e339))
* **desktop:** keys never die and come back to the terminal ([cabc2df](https://github.com/qoop-si/qoop/commit/cabc2df07e5f0f5b3b5d510a850ddf510a330348))
* **desktop:** one qass rule and one needs count ([cbf4768](https://github.com/qoop-si/qoop/commit/cbf476851e6b436d1fb6cd7a7201af57c42a2180))
* **desktop:** qass page, empty first open and daemon down have a next step ([31f784c](https://github.com/qoop-si/qoop/commit/31f784c8385602bb6f53a094e9ad452a4d20ddcc))
* **desktop:** schedules open without a run, fields and lists ([1e45516](https://github.com/qoop-si/qoop/commit/1e45516c7669907e5c2682bb0fc59c36d706f0fe))
* **desktop:** what the re-check found ([792f48c](https://github.com/qoop-si/qoop/commit/792f48c23374d7e1bc8bd59ddba19197a63c1941))
* **runtime:** a hand is for the turn it was given on ([9da007d](https://github.com/qoop-si/qoop/commit/9da007db51c7313757aa7b6b26001bd002564a00))
* **runtime:** hand-offs end when qass stops or stops watching ([7d1cf01](https://github.com/qoop-si/qoop/commit/7d1cf01020fbd943455a49bd62194733e1ab775f))
* **runtime:** the same question asked again has another seal ([1de8d3d](https://github.com/qoop-si/qoop/commit/1de8d3dbfe2b20867a4a98874d501099f08a060a))
* words the review found ([7c66ea7](https://github.com/qoop-si/qoop/commit/7c66ea7b1bddde4c89ef37e05d910844efe8bc54))

## [0.20.0](https://github.com/qoop-si/qoop/compare/v0.19.1...v0.20.0) (2026-11-18)


### New

* **desktop:** an agent's question cards on its Session page ([03c1bc2](https://github.com/qoop-si/qoop/commit/03c1bc2978b4b6c96bd03ba6e0db908a58fafb82))
* hand a question card to qass from its agent's tab ([b9c92ec](https://github.com/qoop-si/qoop/commit/b9c92ec0bade5c2788e261017fb9155988217e0c))
* **tui:** a questions rail on agent tabs, task progress on TaskRef ([bbbc386](https://github.com/qoop-si/qoop/commit/bbbc3869ac72da4f3690edf02839296501a59b6e))
* **tui:** count an agent's open question cards beside its name ([ed3f91d](https://github.com/qoop-si/qoop/commit/ed3f91d096a363aa7277f24d56a914684c5f5e99))
* **tui:** name the questions pane's keys on the key row ([5ce30f7](https://github.com/qoop-si/qoop/commit/5ce30f707dce61bc6ac35c8dec17652503db8a78))
* **tui:** offer the hand-off to qass under an opened card's answers ([dd56531](https://github.com/qoop-si/qoop/commit/dd56531b50be85792b933e9a76c65948208cdf1c))
* **tui:** scope the question pane to one agent's cards ([dcdd210](https://github.com/qoop-si/qoop/commit/dcdd210b0ba2ee3274f36483ffe28f1007bcac8a))
* **tui:** unfold an agent tab's questions rail to its pane ([b61a8ca](https://github.com/qoop-si/qoop/commit/b61a8ca09737e086feb1b691087f300b841346df))


### Fixed

* a card handed to qass names itself, and keeps his words ([e3399d2](https://github.com/qoop-si/qoop/commit/e3399d2691512480ca016e340a966fc311a51325))
* **tui:** a refused answer stays in the questions pane only ([e6afe50](https://github.com/qoop-si/qoop/commit/e6afe506dc25979626a987364f4974ef66a5e15e))
* **tui:** questions pane review fixes ([46e2d8b](https://github.com/qoop-si/qoop/commit/46e2d8b7d09f5596d9c30b8e4225e55a57a35601))
* **tui:** sidebar count on sleeping rows, quiet on stale rows ([3f5ed60](https://github.com/qoop-si/qoop/commit/3f5ed601dd9d3db821b3cf208c120839af1ab33a))
* **tui:** tab rail from the first size, no lone pane title, u32 steps ([b190c9f](https://github.com/qoop-si/qoop/commit/b190c9f565835c88b7d0ee6d650dec61a3e2b69e))

## [0.19.1](https://github.com/qoop-si/qoop/compare/v0.19.0...v0.19.1) (2026-11-18)


### Fixed

* **tui:** mouse selection keeps every row across a scroll ([700b49f](https://github.com/qoop-si/qoop/commit/700b49f7fff1e0f782df30e65c2ac0ab3f5edc1e))

## [0.19.0](https://github.com/qoop-si/qoop/compare/v0.18.1...v0.19.0) (2026-11-18)


### New

* **desktop:** answer agents from the window, with a hold and qass ([1fcc49d](https://github.com/qoop-si/qoop/commit/1fcc49d8318e7c48fb74db3388b8b3a2bc84d3ef))
* **desktop:** app bundle, --version and the missing qoop line ([0b8df77](https://github.com/qoop-si/qoop/commit/0b8df772aaa6689b66f3b396747efe06e3bab55c))
* **desktop:** app shell, home and New work through the mux ([3da6615](https://github.com/qoop-si/qoop/commit/3da66157d427dc2ab0f93c0873a8b1aba9e0dbfa))
* **desktop:** machine states, remote settings and pets ([52d10c1](https://github.com/qoop-si/qoop/commit/52d10c10758a5509a25c1ea246166d380f4d0537))
* **desktop:** qass page with its terminal, switches and rules ([b3e0bbc](https://github.com/qoop-si/qoop/commit/b3e0bbce1a23de23ec7a0ce5fe0e09d644364b7b))
* **desktop:** schedules page with run history and reports ([bd04369](https://github.com/qoop-si/qoop/commit/bd043696306aa95a4c522a8b08b8885db010fb03))
* **desktop:** session view with panes, task strip and review ([eeac53e](https://github.com/qoop-si/qoop/commit/eeac53e856f04ad5964d42f3dc43e49b61717d3d))
* **desktop:** settings page for This Mac with the file beside it ([0bb6f32](https://github.com/qoop-si/qoop/commit/0bb6f3242f466bdec01a6b0b4750c20a6f937c7c))
* **schedule:** run history per schedule and qoop schedule edit ([489503a](https://github.com/qoop-si/qoop/commit/489503aa4ae6a4f39899ec580540c283254a58c9))


### Fixed

* bounded config lock, ASCII window keys, watch open runs ([cc36e4d](https://github.com/qoop-si/qoop/commit/cc36e4d6d75ade4c658e9e0ba15194bbf61c8268))
* build again with link_reason and the shared focus ring ([b35faff](https://github.com/qoop-si/qoop/commit/b35faff26da7bf8cbf39c4106a7f3c3104a88aad))
* **config:** one writer of config.toml at a time; settings fixes ([ab00698](https://github.com/qoop-si/qoop/commit/ab006983be7e3a5107e3c61443bf422b0ad8be95))
* **desktop:** a down machine reads by name and retries at once ([20e1ec2](https://github.com/qoop-si/qoop/commit/20e1ec254c83dae930581bb95447ec5ae6f4853b))
* **desktop:** a new question starts clean; strip, note and next line ([658580c](https://github.com/qoop-si/qoop/commit/658580cb1adfd5646ac967b92423fc9797dc638f))
* **desktop:** a remote's answer through Via counts as heard ([46fa42e](https://github.com/qoop-si/qoop/commit/46fa42ee28e6dff2c88f9dc5c60a7e04cf4e4ffc))
* **desktop:** a stale card says what it waits for ([d8215a4](https://github.com/qoop-si/qoop/commit/d8215a4772d8541a05d5417f15569368d62ce7f5))
* **desktop:** any traffic from a machine counts as heard ([a24d965](https://github.com/qoop-si/qoop/commit/a24d965db9fc0347e349f8a867506d83de3af4b6))
* **desktop:** build on macOS: banner shrink, run test clock, file view ([5876df5](https://github.com/qoop-si/qoop/commit/5876df593f612c2759a5f42d44d9d5a7988ff3a6))
* **desktop:** card answers on hold, Undo key, refusals as sentences ([5a82eeb](https://github.com/qoop-si/qoop/commit/5a82eebb60cbcd3b3d19461cb0c601662989d94b))
* **desktop:** dark pairs on the terminal ground, labels on the top glow ([1e20f86](https://github.com/qoop-si/qoop/commit/1e20f860acdea45c6d7b472550843dc3fddbd47b))
* **desktop:** dark quiet text reads 4.5:1 on a hovered card ([affa52a](https://github.com/qoop-si/qoop/commit/affa52a7045d453b241d9aafa9f0401f02a01cb2))
* **desktop:** drop late remote settings, stale on a silent daemon ([8ef55b5](https://github.com/qoop-si/qoop/commit/8ef55b554768172d47e2032fa4b07a8ce48da435))
* **desktop:** focus ring, remote reopen, live theme, stale header ([c1ef4d5](https://github.com/qoop-si/qoop/commit/c1ef4d5143278cb7e77d739e90c1955dda3afb53))
* **desktop:** focus scrolls into view, fields framed, one needs count ([d2cd1c8](https://github.com/qoop-si/qoop/commit/d2cd1c820a584b459114e57de11de556c737390d))
* **desktop:** glyph list for branch letters, contrast test grounds ([78b065e](https://github.com/qoop-si/qoop/commit/78b065e84073b680f31b26658a0ab59e54e25a2c))
* **desktop:** hand-off Undo takes back the hand-off, one hold timer ([1d9c7d4](https://github.com/qoop-si/qoop/commit/1d9c7d467350ab22eac031c01ce2da02e1cc9fde))
* **desktop:** keep a remote from before pets live on its refusals ([470d662](https://github.com/qoop-si/qoop/commit/470d6628c0ed42f881b64112e6f328087cecc1a6))
* **desktop:** name the qass page's chips apart from home's ([a9d96f4](https://github.com/qoop-si/qoop/commit/a9d96f453011096d7b2532703dc4098bd971194d))
* **desktop:** name the schedule report's read type ([59302e8](https://github.com/qoop-si/qoop/commit/59302e8fb359505dbeb4381b947a94a3fc283ba6))
* **desktop:** offer [agents] in New work, wrap minutes, stronger ring ([5303670](https://github.com/qoop-si/qoop/commit/5303670ac653906ef88f43eadb3d55ff734afd68))
* **desktop:** outline the current page, tab, row and run ([04a277c](https://github.com/qoop-si/qoop/commit/04a277ca0b086a9a9425ebc85170b721c51446ee))
* **desktop:** P1 review fixes, fish-safe quoting ([a3d0487](https://github.com/qoop-si/qoop/commit/a3d048707adb598548d0f0aab0266f50f52cbe52))
* **desktop:** pair every control state fill with its label ink ([f3abf12](https://github.com/qoop-si/qoop/commit/f3abf12ba2211c9640819a816c451def1f3f5a8b))
* **desktop:** qass cards in the Inbox count, keyboard-only autoscroll ([352db79](https://github.com/qoop-si/qoop/commit/352db791771426a439abd23caeed244872996249))
* **desktop:** session keys, wheel steps and review fixes ([3b63b3b](https://github.com/qoop-si/qoop/commit/3b63b3b78dbb73eea1abea958f3d67ac4008a41d))
* **desktop:** settings refuse a file the writer cannot write ([b304c16](https://github.com/qoop-si/qoop/commit/b304c16678a571eb2d8e970773114b67e405c312))
* **desktop:** sheets keep drafts and focus, picks and changes marked ([ef12c8b](https://github.com/qoop-si/qoop/commit/ef12c8b6106f400a5450b4436cfe7db11e7d3fd0))
* **desktop:** stale question card, late Sent line, remote settings title ([42ef604](https://github.com/qoop-si/qoop/commit/42ef6049a7dee3e6cc812eb589668dffa8d0fa27))
* **desktop:** take a Focus event with its zoom ([9fa5ae8](https://github.com/qoop-si/qoop/commit/9fa5ae818613cb7f29a76e57a9bf6d4941a0482c))
* **mux:** send a down link's reason beside the space name ([7900ba8](https://github.com/qoop-si/qoop/commit/7900ba834cf5f9c8f5b6d863289c77a7309464df))
* **qass:** decide a start under a lock; one parameter for Start ([b557bea](https://github.com/qoop-si/qoop/commit/b557bea3e4f47f423e2766e26091df59c0812163))
* **qass:** one start of qass at a time; qass page review fixes ([75ab390](https://github.com/qoop-si/qoop/commit/75ab39096f8e64685568ab5b70c44d3c8cb0eaef))
* **qass:** take back a board left alone instead of a second ([2e931bf](https://github.com/qoop-si/qoop/commit/2e931bfccf92774d09118ed70128f4262a0c50a8))
* **release:** notes gain the desktop line on a re-run ([ed3de05](https://github.com/qoop-si/qoop/commit/ed3de05488591e4bb17f1b116c2e94d96a9c196d))
* **runtime:** the writable test's strings compile ([f606600](https://github.com/qoop-si/qoop/commit/f606600bd67bc81b82c885572e1305da4a8f94da))
* **schedule:** a due slot waits for an open run as Run now does ([4b163cf](https://github.com/qoop-si/qoop/commit/4b163cfea4da55d7bda600308b3b8deea78f4d0f))
* **schedule:** Run now waits for any open run, in one transaction ([1f54099](https://github.com/qoop-si/qoop/commit/1f54099eb67ca031755b33ef1802cc8d7fd0639b))
* **schedule:** Run now waits for the last run; edits send only changes ([f17843e](https://github.com/qoop-si/qoop/commit/f17843e44a7327f22b8220449477ad8c68b202e6))
* **tui:** say offline on the palette's line for a down space ([d3e4075](https://github.com/qoop-si/qoop/commit/d3e407565e02ae85941231f2dcbfe1cf6114c723))

## [0.18.1](https://github.com/qoop-si/qoop/compare/v0.18.0...v0.18.1) (2026-11-18)


### Fixed

* **detect:** read a Claude draft as weak idle, not weak working ([aaa1d65](https://github.com/qoop-si/qoop/commit/aaa1d657ea7224f85d85d3c08aaff959895340bd))
* **detect:** read Claude's Linux record mark like the macOS one ([47d1884](https://github.com/qoop-si/qoop/commit/47d1884870c7a28bfdf50bbf14bd50462c9afcd1))

## [0.18.0](https://github.com/qoop-si/qoop/compare/v0.17.1...v0.18.0) (2026-11-17)


### New

* **cli:** move panes, keep agent views and pass selections for plugins ([4ebacae](https://github.com/qoop-si/qoop/commit/4ebacae8022ecb861b76eaecb346d68c62e3d77d))
* **tui:** herdr plugin link handlers and agent views in the sidebar ([3e29747](https://github.com/qoop-si/qoop/commit/3e2974746e64ac73cfcea8479db7b8a8f232bfb4))

## [0.17.1](https://github.com/qoop-si/qoop/compare/v0.17.0...v0.17.1) (2026-11-16)


### Fixed

* **cli:** make herdr plugins behave as they do under herdr ([b91356c](https://github.com/qoop-si/qoop/commit/b91356c83a9edfa54a5daf71b99c3f493cc222ed))
* **qass:** keep a handled same rest quiet in the watcher ([b6a48a9](https://github.com/qoop-si/qoop/commit/b6a48a944283ad90f071bc1b66af9bf895174de5))

## [0.17.0](https://github.com/qoop-si/qoop/compare/v0.16.0...v0.17.0) (2026-11-15)


### New

* **cli:** install herdr plugins with consent pinned to the manifest ([1899611](https://github.com/qoop-si/qoop/commit/189961138200016efc89afe812b399b2840a07ee))
* **cli:** keep herdr plugin metadata tokens ([e5db1e0](https://github.com/qoop-si/qoop/commit/e5db1e02e56b9aa043d01d209a180525be155260))
* **cli:** let herdr plugins act on terminals and open panes ([68bfdb3](https://github.com/qoop-si/qoop/commit/68bfdb3dbf870a9ee51654d5fb55bae800d60916))
* **cli:** serve herdr plugins from a plugin host ([9915a36](https://github.com/qoop-si/qoop/commit/9915a368005e1f0f6015697f67147846d7530bc1))
* **cli:** translate qoop rows into herdr plugin shapes ([14b4cbb](https://github.com/qoop-si/qoop/commit/14b4cbbc59ad8bbddc4feaade2da5a8fe3ab8203))
* **tui:** list plugin actions in the palette and report focus ([394a6c2](https://github.com/qoop-si/qoop/commit/394a6c2e93005d42f40a19beae724853ce193526))


### Fixed

* **cli:** quote typed shell words safely for fish ([0225184](https://github.com/qoop-si/qoop/commit/02251842071ace09b348d7a1c464cfc05ed3a829))
* **tui:** keep a status line notice while the focused tab prints ([08aa8da](https://github.com/qoop-si/qoop/commit/08aa8dab86872aded81f35b7451d7a9f00d6da9f))

## [0.16.0](https://github.com/qoop-si/qoop/compare/v0.15.0...v0.16.0) (2026-11-14)


### New

* **cli:** qoop race new and ls, one prompt to many agents ([f08f832](https://github.com/qoop-si/qoop/commit/f08f8324cd8aced126d57419a0da75d9c2bb6733))
* **cli:** qoop race rm and ls --test ([3eede6b](https://github.com/qoop-si/qoop/commit/3eede6b764ef954b7571e382db9efe2bd39c7b09))
* **worktree:** finish a worktree with a proof, a pull request, a fast-forward or a discard ([f77ef20](https://github.com/qoop-si/qoop/commit/f77ef2028f8fe5f51ec0e2125f1569d45b5649a1))
* **worktree:** list stale worktrees with ls --stale ([30027e5](https://github.com/qoop-si/qoop/commit/30027e58ea40d60afed2ed8d512d4498e8d60123))
* **worktree:** open a worktree's tab in its repository's space and claim an index ([7ac3dd7](https://github.com/qoop-si/qoop/commit/7ac3dd709e35303ca563533d499c25bdc4cce349))
* **worktree:** set up a new worktree from its space's config ([e51a3c1](https://github.com/qoop-si/qoop/commit/e51a3c18573c21227413dec462c277cd5b0284e0))


### Fixed

* **cli:** race rm closes only its own tabs and rechecks each racer ([c682371](https://github.com/qoop-si/qoop/commit/c682371119106289baccbe5361630b30a6a83418))
* **cli:** race rm closes only the racer's own tab ([2bd63c6](https://github.com/qoop-si/qoop/commit/2bd63c68efd977795edcf121ff509f84aff7e67f))
* **cli:** race rm finds a pruned racer's tab and judges unknown by row ([df95eb0](https://github.com/qoop-si/qoop/commit/df95eb0ccee2b05b926670c3e0a18f7383eb3e2b))
* **update:** wait out a busy binary when asking its version ([814148c](https://github.com/qoop-si/qoop/commit/814148c146c40b342812df207c928e0bcad31ae5))
* **worktree:** call a worktree with nothing the base lacks merged ([d92716a](https://github.com/qoop-si/qoop/commit/d92716a23d239718d8d344fdee610a43685f69a6))
* **worktree:** pass over the finished branch when picking the default base ([955f208](https://github.com/qoop-si/qoop/commit/955f208fc122bcb71287899044ec774677660819))
* **worktree:** prove before deleting, full ref names, bounded remote calls ([10b9e5e](https://github.com/qoop-si/qoop/commit/10b9e5e64484e0b231ef8ae33bfffc1728314be9))
* **worktree:** read origin/HEAD as its branch and bound the pipe drain ([6f4fa0c](https://github.com/qoop-si/qoop/commit/6f4fa0c010513158bdfca92cfc5a3717b32cf410))
* **worktree:** tighten the worktree setup rules and its copy ([68015c7](https://github.com/qoop-si/qoop/commit/68015c7cbc75d92c5fbae3f0c020fbe0deda6bd7))

## [0.15.0](https://github.com/qoop-si/qoop/compare/v0.14.0...v0.15.0) (2026-11-14)


### New

* **asks:** questions carry options, leave after a day and come back ([4718ccc](https://github.com/qoop-si/qoop/commit/4718ccc141d8eb4f32d46f2a33009d811303937d))
* desktop app core, agent menu reader and question notes ([cb18276](https://github.com/qoop-si/qoop/commit/cb18276cd8344c0cd19054e749ece5b4454e28f1))
* **parsed:** rows carry questions, workflows, labels and idle teammates ([6f78cfb](https://github.com/qoop-si/qoop/commit/6f78cfb225a907189e493f376dd9a651bbf5207e))
* **runtime:** AgentRows answers only the rows a client names ([5b40388](https://github.com/qoop-si/qoop/commit/5b403884ba71a63f5add1d23af4c5f1b5b698d5d))
* **runtime:** quiet_rows tells a phone only the row changes it shows ([a30d581](https://github.com/qoop-si/qoop/commit/a30d5811e118fd2eb3b55c9fbf258f6d81b75cda))


### Fixed

* **board:** a task waiting on its agent's sub-agents is working too ([2a1fed7](https://github.com/qoop-si/qoop/commit/2a1fed7494a32d5bb9d2e2b30bda14319863e464))
* **board:** a task whose turn runs is working, not waits ([fb2b6f1](https://github.com/qoop-si/qoop/commit/fb2b6f1f6e915d0b3b4fd79f5518eb10f0a1e707))
* **hooks:** a Claude session closing is no finish ([1dcd975](https://github.com/qoop-si/qoop/commit/1dcd9755aaad44039b58d3687360f11594271bc5))
* **hooks:** give the turn's git look five seconds, as the other calls get ([6a34dc5](https://github.com/qoop-si/qoop/commit/6a34dc5ce90caa12e19d589fc9fd6ee554d69311))
* **pty:** let one /proc scan answer a settle's group lookups on Linux ([0117d2e](https://github.com/qoop-si/qoop/commit/0117d2e176aaf92e675eac077958bc501119b141))
* **qass:** say why the watch switch could not be saved ([6d560b4](https://github.com/qoop-si/qoop/commit/6d560b4b69c94143805454efbe72a5270135e5a6))
* **release:** hub step as its own job, re-runs that keep the release whole ([2e7252e](https://github.com/qoop-si/qoop/commit/2e7252e56e17345889569cd63423403252f8e993))
* **remote:** tell a fish login shell by its version ([81fcaae](https://github.com/qoop-si/qoop/commit/81fcaaedb085b9cce8ec9d751b48a9875129841c))
* **runtime:** a closed task is news to a quiet phone, and a raced look looks again ([f6eddca](https://github.com/qoop-si/qoop/commit/f6eddca5054f1053827f0e61783fb40ab0821658))
* **runtime:** announce a held blocker once, not every 800 ms ([e2c3522](https://github.com/qoop-si/qoop/commit/e2c352269a5a5b8ef013e9bee18a3d7386ca9e69))
* **runtime:** announce a task's row once, and finish only agents' turns ([8af6bcc](https://github.com/qoop-si/qoop/commit/8af6bcced6971822f1801d3f88a78a9ab3ea5843))
* **runtime:** check a caller's token under one lock, not against a stale read ([6986827](https://github.com/qoop-si/qoop/commit/69868274273effc89807831ff9b988637697a401))
* **runtime:** decide each agent row's status once in the daemon ([a5cb55f](https://github.com/qoop-si/qoop/commit/a5cb55f45c63807ceba4298c4e51c1780b09aef1))
* **runtime:** ring the probe on input only, and wait out a busy exec only where nothing leaks ([2dfe578](https://github.com/qoop-si/qoop/commit/2dfe578f8579348c64803f2324151b556297dfc2))
* **runtime:** settle only the terminals that moved on the probe platform ([4046f9e](https://github.com/qoop-si/qoop/commit/4046f9e3078a8a17e6bc9ede588adc6aab125b68))
* **runtime:** the agent's own spinner starts a turn no hook reported ([a66f30e](https://github.com/qoop-si/qoop/commit/a66f30e392f6b88007a5f5a85b901b7ba9a6a9e8))
* **runtime:** wait out a busy binary before a move gives up ([902fc96](https://github.com/qoop-si/qoop/commit/902fc96ac4e003420eb5e1514aec495b5a4d8e3d))
* **status:** a turn that runs is working, whatever card or stage is open ([626b312](https://github.com/qoop-si/qoop/commit/626b312413494fef7a03802625a0bd0685419b74))
* **tui:** draw the daemon's status in the sidebar and the notch ([c5734b0](https://github.com/qoop-si/qoop/commit/c5734b00f8e1a58b90009494e754f33455e5bd27))
* **tui:** read the status in the last views; one bell a finish ([843d79f](https://github.com/qoop-si/qoop/commit/843d79f3399ebe56b2693f3074fa87710a1a36ec))
* **tui:** take the remote swap lock with the shell's exclusive create ([0dfdf63](https://github.com/qoop-si/qoop/commit/0dfdf631041b5dbb18220f2a5dbcc4e3b3a269ae))
