-- Synthetic Crush database (see README.md). Columns follow crush's migrations up to 2026-12.
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    parent_session_id TEXT,
    title TEXT NOT NULL,
    message_count INTEGER NOT NULL DEFAULT 0,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    cost REAL NOT NULL DEFAULT 0.0,
    updated_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    summary_message_id TEXT,
    todos TEXT
);
CREATE TABLE messages (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    role TEXT NOT NULL,
    parts TEXT NOT NULL DEFAULT '[]',
    model TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    finished_at INTEGER,
    provider TEXT,
    is_summary_message INTEGER DEFAULT 0 NOT NULL
);
CREATE TABLE files (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, path TEXT NOT NULL, content TEXT NOT NULL, version INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);

INSERT INTO sessions VALUES ('c0ffee00-0000-4000-8000-000000000501', NULL, 'Demo checks', 9, 5000, 120, 0.0123, 1797156020, 1797156000, 'msg-s1', '[{"content":"Run the checks","status":"completed","active_form":"Running the checks"}]');
INSERT INTO sessions VALUES ('msg-a1$$call-5', 'c0ffee00-0000-4000-8000-000000000501', 'Look around', 2, 300, 5, 0.0004, 1797156011, 1797156008, NULL, NULL);

INSERT INTO messages VALUES ('msg-u1', 'c0ffee00-0000-4000-8000-000000000501', 'user', '[{"type":"text","data":{"text":"Run the demo checks"}}]', NULL, 1797156001, 1797156001, NULL, NULL, 0);
INSERT INTO messages VALUES ('msg-a1', 'c0ffee00-0000-4000-8000-000000000501', 'assistant', '[{"type":"reasoning","data":{"thinking":"Run the script first.","signature":"c2lnbmF0dXJlLWJsb2I=","thought_signature":"","tool_id":"","responses_data":null,"started_at":1797156002000,"finished_at":1797156002500}},{"type":"text","data":{"text":"Running them."}},{"type":"tool_call","data":{"id":"call-1","name":"bash","input":"{\"command\":\"sh test.sh\",\"description\":\"Run checks\"}","provider_executed":false,"finished":true,"started_at_ms":1797156003000}},{"type":"tool_call","data":{"id":"call-2","name":"view","input":"{\"file_path\":\"/work/demo/a.txt\"}","provider_executed":false,"finished":true,"started_at_ms":1797156003100}},{"type":"tool_call","data":{"id":"call-3","name":"edit","input":"{\"file_path\":\"/work/demo/a.txt\",\"old_string\":\"two\",\"new_string\":\"two edited\"}","provider_executed":false,"finished":true,"started_at_ms":1797156003200}},{"type":"tool_call","data":{"id":"call-4","name":"bash","input":"{\"command\":\"rm -rf build\",\"description\":\"Clean\"}","provider_executed":false,"finished":true,"started_at_ms":1797156003300}},{"type":"tool_call","data":{"id":"call-5","name":"agent","input":"{\"prompt\":\"List the files\"}","provider_executed":false,"finished":true,"started_at_ms":1797156003400}},{"type":"finish","data":{"reason":"tool_use","time":1797156003}}]', 'demo-model', 1797156002, 1797156003, 1797156003, 'demo', 0);
INSERT INTO messages VALUES ('msg-t1', 'c0ffee00-0000-4000-8000-000000000501', 'tool', '[{"type":"tool_result","data":{"tool_call_id":"call-1","name":"bash","content":"out-line\n\nerr-line\nExit code 3\n\n<cwd>/work/demo</cwd>","data":"","mime_type":"","metadata":"{\"start_time\":1797156003000,\"end_time\":1797156004000,\"output\":\"out-line\\n\\nerr-line\\nExit code 3\",\"description\":\"Run checks\",\"working_directory\":\"/work/demo\"}","is_error":false,"finished_at_ms":1797156004000}},{"type":"tool_result","data":{"tool_call_id":"call-2","name":"view","content":"one\ntwo\nthree","data":"","mime_type":"","metadata":"","is_error":false,"finished_at_ms":1797156004100}},{"type":"tool_result","data":{"tool_call_id":"call-3","name":"edit","content":"<result>\nContent replaced in file: /work/demo/a.txt\n</result>","data":"","mime_type":"","metadata":"{\"additions\":1,\"removals\":1}","is_error":false,"finished_at_ms":1797156004200}},{"type":"tool_result","data":{"tool_call_id":"call-4","name":"bash","content":"User denied permission","data":"","mime_type":"","metadata":"","is_error":true,"outcome":"denied","finished_at_ms":1797156004300}},{"type":"tool_result","data":{"tool_call_id":"call-5","name":"agent","content":"Two files.","data":"","mime_type":"","metadata":"","is_error":false,"finished_at_ms":1797156011000}}]', NULL, 1797156004, 1797156011, NULL, NULL, 0);
INSERT INTO messages VALUES ('msg-a2', 'c0ffee00-0000-4000-8000-000000000501', 'assistant', '[{"type":"text","data":{"text":"test.sh exited with code 3; a.txt is edited."}},{"type":"finish","data":{"reason":"end_turn","time":1797156012}}]', 'demo-model', 1797156012, 1797156012, 1797156012, 'demo', 0);
INSERT INTO messages VALUES ('msg-u2', 'c0ffee00-0000-4000-8000-000000000501', 'user', '[{"type":"shell_command","data":{"command":"ls","output":"a.txt\ntest.sh","exit_code":0}}]', NULL, 1797156013, 1797156013, NULL, NULL, 0);
INSERT INTO messages VALUES ('msg-bad', 'c0ffee00-0000-4000-8000-000000000501', 'user', '[{"type":"text","data":', NULL, 1797156014, 1797156014, NULL, NULL, 0);
INSERT INTO messages VALUES ('msg-s1', 'c0ffee00-0000-4000-8000-000000000501', 'assistant', '[{"type":"text","data":{"text":"Ran the demo checks and edited a.txt."}},{"type":"finish","data":{"reason":"end_turn","time":1797156015}}]', 'demo-model', 1797156015, 1797156015, 1797156015, 'demo', 1);
INSERT INTO messages VALUES ('msg-a3', 'c0ffee00-0000-4000-8000-000000000501', 'assistant', '[{"type":"finish","data":{"reason":"error","time":1797156016,"message":"provider overloaded","details":"overloaded_error"}}]', 'demo-model', 1797156016, 1797156016, 1797156016, 'demo', 0);

INSERT INTO messages VALUES ('msg-c1', 'msg-a1$$call-5', 'user', '[{"type":"text","data":{"text":"List the files"}}]', NULL, 1797156008, 1797156008, NULL, NULL, 0);
INSERT INTO messages VALUES ('msg-c2', 'msg-a1$$call-5', 'assistant', '[{"type":"text","data":{"text":"Two files."}},{"type":"finish","data":{"reason":"end_turn","time":1797156011}}]', 'demo-model', 1797156011, 1797156011, 1797156011, 'demo', 0);
