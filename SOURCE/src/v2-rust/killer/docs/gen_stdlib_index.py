#!/usr/bin/env python3
"""Regenerate the standard-library index in docs/STDLIB_INDEX.md.

Names come from `const BUILTINS` in src/compiler.rs (the real registry). Names listed in
parity/REGISTERED_BUT_DEAD.txt are flagged: they are registered but not callable.
Descriptions are one-liners written by hand below (DESC) or derived from the name prefix (PREFIX);
a name with no entry gets the generic text of its group. Run:  python docs/gen_stdlib_index.py
"""
import os
import re

HERE = os.path.dirname(os.path.abspath(__file__))
CRATE = os.path.dirname(HERE)

DESC = {
    # polyglot @lang { } blocks (docs/LANGUAGE.md "Polyglot blocks")
    "polyglot_check": "polyglot_check(lang): true when the language is allowed and its runtime is installed",
    "polyglot_exec": "polyglot_exec(lang, code): stdout of the block; a non-zero exit is a POLYGLOT_E_EXIT error",
    "polyglot_exec_args": "what @lang(a, b) { } compiles to: polyglot_exec_args(lang, code, \"a,b\", a, b)",
    "polyglot_list": "polyglot_list(): installed runtimes with absolute paths and versions",
    "polyglot_run": "polyglot_run(lang, code): dict of stdout, stderr and code; a non-zero exit is not an error",
    "polyglot_stream": "polyglot_stream(lang, code): like polyglot_exec, printing lines as they arrive",
    # core / output
    "print": "write values separated by spaces, then a newline (same as println; use stdout_write for no newline)", "println": "write values separated by spaces, then a newline",
    "len": "length of a string, list, dict, set", "length": "alias of len",
    "push": "append an item to a list (in place)", "pop": "remove and return the last item of a list",
    "contains": "true if a list/string/dict contains the item", "index_of": "position of an item or substring, -1 if absent",
    "get": "dict lookup with a default: get(d, key, default)", "setdefault": "dict: insert default if key missing, return value",
    "copy": "shallow copy of a list or dict", "reversed": "reversed copy of a list or string",
    "range": "list of integers: range(n), range(a, b), range(a, b, step)", "type_of": "type name of a value",
    "type": "type name of a value: number, string, bool, null, array, dict, set, ...", "to_string": "convert to string",
    "str": "convert to string", "int": "convert to integer", "float": "convert to float", "bool": "convert to boolean",
    "to_int": "convert to integer", "to_float": "convert to float", "to_integer": "convert to integer",
    "keys": "list of dict keys", "values": "list of dict values", "entries": "list of [key, value] pairs of a dict",
    "sort": "sort a list in place or return sorted copy (see sorted)", "sorted": "sorted copy; optional key function",
    "reverse": "reverse a list or string (returns a new value)", "join": "join list items with a separator",
    "split": "split a string on a separator", "trim": "strip whitespace on both ends", "replace": "replace all occurrences of a substring",
    "upper": "uppercase a string", "lower": "lowercase a string", "starts_with": "string starts with prefix", "ends_with": "string ends with suffix",
    "startsWith": "alias of starts_with", "endsWith": "alias of ends_with", "substr": "substring by start and length",
    "substring": "substring by start and end", "slice": "slice(x, start, end) of a list or string",
    "format": "string formatting: format(\"{} is {:.2}\", a, b) with {}, {N} and {:.N} placeholders", "parse_int": "parse text to int",
    "parse_float": "parse text to float", "parseInt": "parse text to integer", "parseFloat": "parse text to float",
    "abs": "absolute value", "floor": "round down", "ceil": "round up", "round": "round to nearest", "sqrt": "square root", "pow": "power",
    "sin": "sine", "cos": "cosine", "tan": "tangent", "random": "random float in [0, 1)",
    "bit_and": "bitwise and", "bit_or": "bitwise or", "bit_xor": "bitwise xor", "bit_shl": "shift left", "bit_shr": "shift right",
    "bit_not": "bitwise not", "bit_rotl": "rotate left", "bit_rotr": "rotate right",
    "min": "smallest of the arguments or of a list", "max": "largest of the arguments or of a list",
    "math_eval": "evaluate a math expression string", "math_eval_subst": "evaluate a math expression with variable substitution",
    "time_now": "current time", "time_ms": "milliseconds timestamp", "sleep": "pause for N milliseconds", "sleep_ms": "pause for N milliseconds",
    "concat": "concatenate lists or strings", "iterKeys": "iterate dict keys", "insert": "insert(list, index, item)",
    "delete": "delete(dict, key) or remove from a list", "set": "construct or mutate a set/collection", "entries ": "",
    "assert": "abort with an error if the condition is false", "assert_eq": "assert two values are equal",
    "assert_ne": "assert two values differ", "assert_true": "assert value is true", "assert_false": "assert value is false",
    "assert_contains": "assert a collection contains an item", "assert_nil": "assert value is null",
    "isNaN": "true if value is NaN", "isFinite": "true if value is a finite number", "String": "convert to string (JS-style alias)",
    "Number": "convert to number (JS-style alias)", "Boolean": "convert to boolean (JS-style alias)",
    "indexOf": "alias of index_of", "repeat": "repeat a string N times", "charAt": "character at index", "charCodeAt": "code of character at index",
    "includes": "alias of contains", "sum": "sum of a list", "enumerate": "list of [index, item] pairs", "all": "true if every item is truthy",
    "any": "true if some item is truthy", "zip": "pair up items of several lists",
    "readFile": "read a whole file as a string", "writeFile": "write a string to a file", "appendFile": "append a string to a file",
    "deleteFile": "delete a file", "fileExists": "true if the path exists", "fileSize": "size of a file in bytes", "fileCopy": "copy a file",
    "renameFile": "rename or move a file", "listDir": "list the names in a directory", "mkdir": "create a directory",
    "pathJoin": "join path parts", "pathBasename": "file name part of a path", "pathDirname": "directory part of a path",
    "pathExtension": "file extension of a path", "readBytes": "read a file as bytes", "writeBytes": "write bytes to a file",
    "system_time_ms": "wall-clock milliseconds since the Unix epoch", "thread_sleep_ms": "sleep the current thread",
    "parse_json": "parse JSON text", "json_parse": "parse JSON text into dicts/lists", "json_encode": "encode a value as JSON text",
    "json_stringify": "encode a value as compact JSON text", "json_pretty": "encode a value as indented JSON text",
    "parse_csv": "parse CSV text into rows", "to_csv": "encode rows as CSV", "to_yaml": "encode a value as YAML",
    "now": "current date-time value", "parse_datetime": "parse a date-time string", "format_datetime": "format a date-time",
    "date_now": "current date", "date_parse": "parse a date string", "date_format": "format a date", "date_add": "add days to a date",
    "date_diff": "difference between dates", "date_year": "year of a date", "date_month": "month of a date", "date_day": "day of a date",
    "timestamp": "seconds (or ms) since the Unix epoch as a number",
    "secure_encrypt": "encrypt text with a password: PBKDF2-SHA256 key, ChaCha20-Poly1305 (RFC 8439), random salt and nonce; returns base64",
    "secure_decrypt": "decrypt secure_encrypt output (error on a wrong password or changed data); also reads the older format",
    "secure_random_bytes": "base64 of random bytes from the operating system's cryptographic generator (up to 1024)",
    "secure_hash": "SHA-256 of a value as hex",
    "dict_merge": "new dict with the keys of every argument, a later one wins a repeated key; `{...a, \"k\": 1}` compiles to this",
    "hex": "number to text such as \"0xff\"", "bin": "number to text such as \"0b101\"", "oct": "number to text such as \"0o10\"",
    "uuid": "random version 4 UUID text",
    "round": "round to nearest, or to `digits` decimals: round(x[, digits])", "int": "convert to integer; int(text, base) parses digits in base 2 to 36",
    "ord": "character code of a one-character string", "chr": "character for a code", "pad_left": "left-pad a string to a width",
    "pad_right": "right-pad a string to a width", "strip": "strip whitespace on both ends", "lstrip": "strip leading whitespace",
    "rstrip": "strip trailing whitespace", "capitalize": "capitalize the first letter", "title": "title-case a string",
    "swapcase": "swap letter case", "center": "center a string in a width", "zfill": "left-pad with zeros", "isdigit": "all characters are digits",
    "isalpha": "all characters are letters", "isalnum": "all characters are letters or digits", "isspace": "all characters are whitespace",
    "isupper": "all letters are uppercase", "islower": "all letters are lowercase", "splitlines": "split on line breaks",
    "find": "index of a substring, -1 if absent", "rfind": "last index of a substring, -1 if absent", "count": "count occurrences of a substring",
    "base64_encode": "Base64-encode", "base64_decode": "Base64-decode", "b64_encode": "Base64-encode", "b64_decode": "Base64-decode",
    "hex_encode": "hex-encode", "hex_decode": "hex-decode", "hmac_sha256": "HMAC-SHA256", "sha256": "SHA-256 digest (hex)",
    "sha256_bytes": "SHA-256 digest of bytes",
    "log": "natural logarithm", "log2": "base-2 logarithm", "log10": "base-10 logarithm", "exp": "e to the power x", "cbrt": "cube root",
    "trunc": "truncate toward zero", "sign": "sign of a number (-1, 0, 1)", "atan2": "two-argument arctangent", "hypot": "sqrt(x*x + y*y)",
    "asin": "arcsine", "acos": "arccosine", "atan": "arctangent", "sinh": "hyperbolic sine", "cosh": "hyperbolic cosine", "tanh": "hyperbolic tangent",
    "degrees": "radians to degrees", "radians": "degrees to radians", "gcd": "greatest common divisor", "lcm": "least common multiple",
    "mean": "arithmetic mean", "median": "median", "variance": "sample variance", "stdev": "sample standard deviation",
    "pvariance": "population variance", "pstdev": "population standard deviation",
    "env": "read an environment variable (null if unset)", "args": "list of command-line arguments", "cli_args": "list of command-line arguments",
    "exit": "exit the process with a status code", "process_exit": "exit the process", "env_get": "read an environment variable", "env_set": "set an environment variable",
    "gc_stats": "garbage-collector statistics", "jit_stats": "JIT statistics", "memo_stats": "memoization cache counters (memo_stats() or memo_stats(\"fn\"))", "instanceof": "instanceof(obj, Class)",
    "dict_from_pairs": "build a dict from [key, value] pairs", "map": "map(list, fn): apply a function to every item",
    "filter": "filter(list, fn): keep items for which fn is truthy", "reduce": "reduce(list, fn, initial): fold a list",
    "hash_map_new": "create a hash map", "hash_map_insert": "insert into a hash map", "hash_map_get": "look up in a hash map",
    "hash_map_contains": "hash map contains key", "hash_map_remove": "remove from a hash map", "hash_map_size": "number of entries",
    "hash_map_keys": "keys of a hash map", "hash_map_values": "values of a hash map",
    "set_new": "new empty set", "set_from_array": "set from a list", "set_to_array": "list from a set", "set_add": "add an item to a set",
    "set_remove": "remove an item from a set", "set_has": "set contains item", "set_size": "number of items", "set_clear": "remove all items",
    "set_union": "union of two sets", "set_intersection": "intersection of two sets", "set_difference": "difference of two sets",
    "mutex_new": "create a mutex holding a value", "mutex_get": "read the mutex value", "mutex_set": "set the mutex value",
    "mutex_add": "atomically add to the mutex value", "mutex_free": "release a mutex",
    "chan_new": "create a channel", "chan_send": "send a value on a channel", "chan_recv": "receive from a channel (blocks)",
    "chan_try_recv": "receive without blocking (`null` when empty, so a sent `null` looks the same)", "chan_poll": "receive without blocking: `[true, value]`, or `[false, null]` when empty", "chan_close": "close a channel",
    "async_spawn": "run a function asynchronously, returns a handle", "async_await": "wait for a handle and return its result",
    "async_all": "wait for all handles", "async_race": "first handle to finish", "async_sleep": "async sleep", "async_timeout": "await with a timeout",
    "async_chain": "chain async steps", "async_map": "map a function asynchronously", "parallel_map": "parallel_map(f, list): f over the list on all CPU cores, results in input order (KILLER_THREADS overrides)", "async_resolve": "an already-resolved future",
    "async_reject": "an already-failed future", "await_future": "wait for a future", "spawn_thread": "run a function on an OS thread",
    "join_thread": "wait for a thread and get its result",
    "http_get": "HTTP GET", "http_post": "HTTP POST", "http_post_json": "HTTP POST a JSON body", "http_put": "HTTP PUT", "http_delete": "HTTP DELETE",
    "http_patch": "HTTP PATCH", "http_head": "HTTP HEAD", "http_status": "HTTP status code of a request", "http_download": "download a URL to a file",
    "http_get_json": "HTTP GET and parse JSON", "http_with_headers": "HTTP request with custom headers",
    "regex_match": "true if the pattern matches", "regex_find": "first match", "regex_find_all": "all matches", "regex_replace": "replace matches",
    "regex_split": "split on a pattern", "regex_test": "true if the pattern matches",
    "db_open": "open a key-value database file", "db_get": "read a key", "db_set": "write a key", "db_delete": "delete a key", "db_keys": "all keys",
    "db_keys_prefix": "keys with a prefix", "db_count": "number of keys", "db_close": "close the database", "db_drop": "delete the database",
    "readline": "read a line from stdin", "readline_prompt": "print a prompt, then read a line",
    "file_read": "alias of readFile", "file_write": "alias of writeFile",
    "file_exists": "alias of fileExists", "file_delete": "alias of deleteFile",
    "file_append": "alias of appendFile",
    "T_POS": "trit constant: true", "T_NEG": "trit constant: false", "T_ZERO": "trit constant: unknown",
    "uncertain": "build an uncertain value: value with margin", "gauss": "uncertain value from mean and sigma",
    "unc_value": "central value of an uncertain number", "unc_margin": "margin of an uncertain number", "unc_lo": "lower bound", "unc_hi": "upper bound",
    "unc_sigma": "sigma of an uncertain number", "prob_gt": "probability that the value exceeds a threshold", "prob_lt": "probability that the value is below a threshold",
    "lint": "lint source text", "lint_code": "lint a source string", "lint_file": "lint a file", "fmt": "format source text", "fmt_file": "format a file",
    "help": "built-in help", "help_search": "search the help", "help_list": "list help topics",
    "call_native": "call a native function pointer", "sizeof": "size of a type in bytes", "alignof": "alignment of a type",
    "compress": "compress data", "decompress": "decompress data", "rle": "run-length encode", "lz77": "LZ77 compression (registered but not implemented)",
    "compress_ratio": "compression ratio", "compress_info": "compression information",
    "cpuid": "CPUID information (x86-64 only)", "rdtsc": "CPU timestamp counter (x86-64 only)",
    "auto": "reasoning-mode name (registered but not implemented as a function)", "factual": "reasoning-mode name (registered but not implemented as a function)",
    "math": "reasoning-mode name (registered but not implemented as a function)", "reasoning": "reasoning-mode name for the AI helpers",
    "web": "reasoning-mode name for the AI helpers", "rlm": "RLM reasoning entry point; needs a configured provider", "nova": "Nova format entry (registered but not implemented)",
    "auto_fix": "suggest an automatic fix for source or an error", "auto_test": "generate tests for source", "debug_check": "check source for likely bugs",
    "error_enhance": "add hints to an error message", "explain_error": "explain an error message", "killer_debug_agent": "AI debugging agent; needs a configured provider",
    "native_think": "local reasoning helper", "perf_profile": "profile a piece of code", "suggest": "suggest an improvement for source",
    "suggest_refactor": "suggest a refactoring for source", "import": "import a module at run time", "import_list": "list imported modules", "import_clear": "clear the import cache",
    "int_to_trit": "convert an integer to a trit", "to_bytes": "convert a value to bytes", "to_pointer": "convert an integer to a raw pointer (unsafe)",
    "fence": "memory fence (unsafe, low level)", "wfi": "wait-for-interrupt (unsafe, bare-metal only)",
    "errno": "last OS error number", "gdt_encode": "encode a GDT entry", "idt_encode": "encode an IDT entry",
}

# (prefix, group title, generic description)
NEWDESC = {
    "big": "convert a number or string to a bigint", "factorial": "n! as an exact bigint", "divmod": "divmod(a, b) -> [quotient, remainder], floor semantics",
    "idiv": "integer (floor) division, exact for bigints", "powmod": "powmod(base, exp, mod): modular exponentiation without huge intermediates",
    "isqrt": "integer square root", "bit_length": "number of bits of an integer", "__iter_pairs": "internal: turns a dict into [key, value] pairs for `for k, v in d`",
    "serve": "serve(port, handler[, opts]): HTTP server on this thread; handler(req) returns text, a dict or JSON",
    "serve_once": "serve exactly one request, then return", "route": "route(method, path, fn): register a handler; `:name` and trailing `*` match path parts",
    "routes_clear": "remove all registered routes", "server_stop": "stop the running server after the current response", "free_port": "an unused local TCP port", "metric_inc": "metric_inc(name[, labels[, by]]): add to a Prometheus counter (or a gauge)", "metric_set": "metric_set(name, value[, labels]): set a Prometheus gauge", "metrics_text": "the Prometheus text exposition of the server and script metrics",
    "http_request": "http_request({method, url, headers, body, timeout, retries}) -> {status, headers, body}",
    "vec_new": "vec_new(dim): create an in-memory vector store handle", "vec_add": "vec_add(store, id, vector[, meta]): insert or replace an entry",
    "vec_search": "vec_search(store, query, k[, filter]): nearest entries by cosine similarity, as [{id, score, meta}]",
    "vec_get": "fetch one entry by id", "vec_delete": "remove an entry by id (true if it existed)", "vec_len": "number of entries", "vec_clear": "remove all entries",
    "vec_free": "release a store", "vec_save": "write a store to a file", "vec_load": "read a store written by vec_save",
    "cosine": "cosine similarity of two number lists (f64, SIMD)", "dot": "dot product (f64, SIMD)", "norm": "Euclidean norm (f64, SIMD)", "top_k": "top_k(scores, k): indexes of the k largest",
    "chunk_text": "chunk_text(text, size, overlap): sliding character windows that avoid cutting words", "chunk_by_sentence": "chunk_by_sentence(text, max_chars): pack whole sentences",
    "count_tokens": "approximate token count (no model tokenizer; roughly 10-20 percent off GPT-style counts)", "build_rag_prompt": "build_rag_prompt(question, chunks): grounded prompt text",
    "mock_embed": "mock_embed(text, dim): deterministic offline embedding for tests and demos", "llm_embed_batch": "embed many texts through a provider (OpenAI, Ollama, any compatible server)",
    "ai_cache_stats": "AI disk cache counters: entries, bytes, hits, misses, writes, dir, mode", "ai_cache_prune": "apply the AI cache size and age limits now; returns entries removed",
    "ai_cache_clear": "delete every AI disk cache entry; returns how many", "llm_complete": "llm_complete(opts, prompt) or (provider, model, key, prompt): one chat completion; cache: true caches it",
    "log_debug": "log at debug level (message[, fields])", "log_info": "log at info level", "log_warn": "log at warn level", "log_error": "log at error level",
    "log_set_level": "set the minimum log level at run time", "load_env": "load a .env file into the environment without overriding existing variables; returns the names set",
    "pg_connect": "connect to PostgreSQL (postgres:// URL or dict; SCRAM-SHA-256; plaintext, no TLS)", "pg_query": "run SQL on PostgreSQL; $1.. params bound as text; returns columns, rows, command, row_count",
    "pg_exec": "run SQL on PostgreSQL and return the affected row count", "pg_close": "close a PostgreSQL connection",
    "mysql_connect": "connect to MySQL / MariaDB (mysql:// URL or dict; native_password and caching_sha2_password; optional TLS)",
    "mysql_query": "run SQL on MySQL / MariaDB; returns an array of row dicts; ? params use server-side prepared statements",
    "mysql_exec": "run SQL on MySQL / MariaDB; returns {affected, last_insert_id}; ? params use server-side prepared statements",
    "mysql_ping": "check that a MySQL / MariaDB connection still answers", "mysql_close": "close a MySQL / MariaDB connection",
    "overlay_open": "overlay_open(x, y, w, h): create a transparent, always-on-top, click-through window that never takes focus (Windows; an in-memory canvas when headless)",
    "overlay_close": "destroy the overlay; returns whether one was open", "overlay_clear": "make every pixel of the overlay transparent",
    "overlay_rect": "overlay_rect(x, y, w, h, 0xAARRGGBB[, radius]): filled, optionally rounded rectangle with alpha blending",
    "overlay_text": "overlay_text(x, y, w, h, text, size, 0xAARRGGBB): anti-aliased text centred in a box (Windows only; no-op elsewhere)",
    "overlay_present": "show what was drawn and process window messages; false once the window is closed",
    "overlay_move": "move the overlay window to screen position (x, y)", "overlay_pixel": "read an overlay pixel back as 0xAARRGGBB (0 outside the canvas)",
    "overlay_snapshot": "remember the current overlay drawing, so a static layer is drawn once", "overlay_restore": "bring back the drawing remembered by overlay_snapshot; moving parts are then drawn on top",
    "overlay_size": "[width, height] of the overlay canvas",
    "parquet_write": "parquet_write(path, table): write an Apache Parquet file from a dict of columns or an array of row dicts; returns the row count",
    "parquet_read": "parquet_read(path): rows of a Parquet file as an array of dicts (snappy and dictionary pages, DECIMAL, DATE, TIMESTAMP)",
    "parquet_read_columns": "parquet_read_columns(path): a Parquet file as a dict of column arrays",
    "parquet_schema": "parquet_schema(path): [{name, type}] of a Parquet file without reading the data",
    "conn_open": "conn_open(url): open \"duckdb:\" / \"sqlite:\" / \"sqlite:file.db\" (build with --features duckdb / sqlite), \"postgres://user:password@host/db\", \"mysql://user:pw@host/db\" or \"sql:file\" (Killer's own engine); returns a handle",
    "conn_query": "conn_query(h, sql, params?): rows of a query as an array of dicts; ? placeholders take the params list",
    "conn_exec": "conn_exec(h, sql, params?): run one statement; returns the number of rows it changed",
    "conn_script": "conn_script(h, sql): run several statements separated by ; (DuckDB, SQLite, PostgreSQL, MySQL)",
    "conn_load": "conn_load(h, table, data): create a table from a dict of columns or an array of row dicts and fill it (DuckDB, SQLite, PostgreSQL, MySQL)",
    "conn_close": "conn_close(h): close a connection from conn_open", "conn_engines": "the database engines this build has: \"sql\", \"mysql\", \"duckdb\" / \"sqlite\" when built in, and \"postgres\"",
    "redis_connect": "redis_connect(url[, opts]): connect to Redis (redis:// or rediss://, AUTH and SELECT from the URL; RESP2); returns a handle",
    "redis_cmd": "redis_cmd(h, [\"SET\", key, value]): send one command; replies map to string, number, null or array; an error reply is an error",
    "redis_pipeline": "redis_pipeline(h, [[cmd...], ...]): send many commands in one go; errors become {\"error\": text} entries",
    "redis_close": "redis_close(h): send QUIT and close the connection",
    "kafka_connect": "kafka_connect(\"host:port,...\"[, opts]): connect to a Kafka broker (real wire protocol, plaintext, no consumer groups); returns a handle",
    "kafka_topics": "kafka_topics(h): [{name, partitions, internal}] from the cluster metadata",
    "kafka_produce": "kafka_produce(h, topic, partition, messages): send strings or {key, value, headers, timestamp} dicts as one record batch; returns the first offset",
    "kafka_fetch": "kafka_fetch(h, topic, partition, offset, max_bytes): [{offset, timestamp, key, value, headers}] from an offset (uncompressed batches only)",
    "kafka_offsets": "kafka_offsets(h, topic, partition): {earliest, latest} offsets", "kafka_close": "kafka_close(h): close a Kafka connection",
}
DESC.update(NEWDESC)

PREFIX = [
    ("nova_", "Nova columnar data format", "Nova columnar-format helper"),
    ("kore_", "Kore data format", "Kore data-format helper"),
    ("trit_", "Trits (three-valued logic)", "trit operation"),
    ("tryte_", "Trits (three-valued logic)", "tryte (group of trits) operation"),
    ("fuzzy_", "Trits (three-valued logic)", "fuzzy-logic operation"),
    ("signal_", "Signals", "signal value with confidence"),
    ("qubit_", "Qubits", "qubit simulation operation"),
    ("ai_", "AI and LLM (needs a provider)", "AI helper; needs a configured provider"),
    ("llm_", "AI and LLM (needs a provider)", "LLM client call; needs a configured provider"),
    ("khlm_", "AI and LLM (needs a provider)", "KHLM assistant call"),
    ("kala_", "AI and LLM (needs a provider)", "Kala assistant call"),
    ("rlm_", "AI and LLM (needs a provider)", "RLM reasoning call"),
    ("ghost_", "AI and LLM (needs a provider)", "Ghost solver/assistant call"),
    ("vmem_", "AI and LLM (needs a provider)", "vector-memory store operation"),
    ("tool_", "AI and LLM (needs a provider)", "tool registry operation"),
    ("imagine", "AI and LLM (needs a provider)", "imagination module call"),
    ("affect_", "AI and LLM (needs a provider)", "affect-state call"),
    ("guardian_", "AI and LLM (needs a provider)", "guardian safety check"),
    ("image_", "AI and LLM (needs a provider)", "image helper"),
    ("ffi_", "Foreign function interface", "C FFI operation"),
    ("bytes_", "Bytes and memory", "byte-buffer operation"),
    ("ptr_", "Bytes and memory", "raw pointer operation"),
    ("mem_", "Bytes and memory", "raw memory access (unsafe)"),
    ("volatile_", "Bytes and memory", "volatile memory access (unsafe)"),
    ("io_port_", "Bytes and memory", "x86 I/O port access (unsafe, x86-64 only)"),
    ("mmap_", "Bytes and memory", "memory-mapped page operation (unsafe)"),
    ("atomic_", "Bytes and memory", "atomic memory operation"),
    ("int_to_bytes", "Bytes and memory", "integer to bytes"),
    ("bytes_to_int", "Bytes and memory", "bytes to integer"),
    ("pkg_", "Packages", "package-manager operation"),
    ("lsp_", "Tooling", "language-server operation"),
    ("dap_", "Tooling", "debug-adapter operation"),
    ("docs_", "Tooling", "documentation generator operation"),
    ("doc_", "Tooling", "doc-comment operation"),
    ("bench_", "Tooling", "benchmark helper"),
    ("repl_", "Tooling", "REPL completion helper"),
    ("stack_", "Tooling", "stack-trace helper"),
    ("watch", "Tooling", "value/file watcher"),
    ("ui_", "UI", "UI runtime helper"),
    ("overlay_", "UI", "overlay window helper"),
    ("parquet_", "Data formats", "Parquet file helper"),
    ("conn_", "Regex and database", "database connection helper"),
    ("mysql_", "Regex and database", "MySQL / MariaDB client call"),
    ("redis_", "Regex and database", "Redis client helper"),
    ("kafka_", "Network", "Kafka client helper"),
    ("mic_", "Device (Android only)", "microphone helper (Android feature; reports simulated state on desktop)"),
    ("call_detect_", "Device (Android only)", "call detection helper (Android feature)"),
    ("phone_", "Device (Android only)", "phone helper (Android feature)"),
    ("service_", "Device (Android only)", "Android service helper"),
    ("secure_", "Security", "encryption / secure-storage helper"),
    ("evidence_", "Security", "evidence hashing helper"),
    ("polyglot_", "Polyglot", "polyglot execution helper"),
    ("disk_", "OS-level (unsafe)", "raw disk access"),
    ("page_", "OS-level (unsafe)", "page-table operation"),
    ("interrupts_", "OS-level (unsafe)", "interrupt control (x86-64 only)"),
]

GROUPS = [
    "Core", "Strings", "Math and statistics", "Collections and sets", "Files, paths and time", "Data formats",
    "Big integers", "Concurrency", "Network", "Vectors, RAG and embeddings", "Logging", "Regex and database", "Trits (three-valued logic)", "Signals", "Qubits", "Uncertain values",
    "AI and LLM (needs a provider)", "Nova columnar data format", "Kore data format", "Foreign function interface",
    "Bytes and memory", "Packages", "Tooling", "UI", "Device (Android only)", "Security", "Polyglot", "OS-level (unsafe)", "Other",
]

NAMES_BY_GROUP = {
    "Big integers": "big factorial divmod idiv powmod isqrt bit_length".split(),
    "Vectors, RAG and embeddings": "vec_new vec_add vec_search vec_get vec_delete vec_len vec_clear vec_free vec_save vec_load cosine dot norm top_k chunk_text "
                                   "chunk_by_sentence count_tokens build_rag_prompt mock_embed llm_embed_batch".split(),
    "Logging": "log_debug log_info log_warn log_error log_set_level load_env".split(),
    "Strings": "upper lower trim strip lstrip rstrip split join replace starts_with ends_with startsWith endsWith substr substring repeat charAt charCodeAt "
               "ord chr pad_left pad_right capitalize title swapcase center zfill isdigit isalpha isalnum isspace isupper islower splitlines find rfind count "
               "format indexOf includes base64_encode base64_decode b64_encode b64_decode hex_encode hex_decode sha256 sha256_bytes hmac_sha256".split(),
    "Math and statistics": "abs floor ceil round sqrt pow sin cos tan asin acos atan atan2 sinh cosh tanh log log2 log10 exp cbrt trunc sign hypot degrees radians "
                           "gcd lcm mean median variance stdev pvariance pstdev random min max sum math_eval math_eval_subst bit_and bit_or bit_xor bit_shl bit_shr "
                           "bit_not bit_rotl bit_rotr isNaN isFinite parseInt parseFloat parse_int parse_float".split(),
    "Collections and sets": "len length push pop contains index_of get setdefault copy reversed range keys values entries sort sorted reverse insert delete concat "
                            "iterKeys slice enumerate zip all any map filter reduce dict_from_pairs set hash_map_new hash_map_insert hash_map_get hash_map_contains "
                            "hash_map_remove hash_map_size hash_map_keys hash_map_values set_new set_from_array set_to_array set_add set_remove set_has set_size "
                            "set_clear set_union set_intersection set_difference".split(),
    "Files, paths and time": "readFile writeFile appendFile deleteFile fileExists fileSize fileCopy renameFile listDir mkdir pathJoin pathBasename pathDirname "
                             "pathExtension readBytes writeBytes file_read file_write file_exists file_delete file_append readline readline_prompt time_now time_ms "
                             "sleep sleep_ms system_time_ms thread_sleep_ms now parse_datetime format_datetime date_now date_parse date_format date_add date_diff "
                             "date_year date_month date_day timestamp env env_get env_set args cli_args exit process_exit".split(),
    "Data formats": "parse_json json_parse json_encode json_stringify json_pretty parse_csv to_csv to_yaml compress decompress rle lz77 compress_ratio compress_info".split(),
    "Concurrency": "mutex_new mutex_get mutex_set mutex_add mutex_free chan_new chan_send chan_recv chan_try_recv chan_poll chan_close async_spawn async_await async_all "
                   "async_race async_sleep async_timeout async_chain async_map async_resolve async_reject await_future spawn_thread join_thread parallel_map".split(),
    "Network": "serve serve_once route routes_clear server_stop free_port metric_inc metric_set metrics_text http_request http_get http_post http_post_json http_put http_delete http_patch http_head http_status http_download http_get_json http_with_headers".split(),
    "Regex and database": "regex_match regex_find regex_find_all regex_replace regex_split regex_test db_open db_get db_set db_delete db_keys db_keys_prefix db_count db_close db_drop".split(),
    "Uncertain values": "uncertain gauss unc_value unc_margin unc_lo unc_hi unc_sigma prob_gt prob_lt".split(),
    "Core": "print println type type_of to_string to_int to_float to_integer str int float bool String Number Boolean assert assert_eq assert_ne assert_true "
            "assert_false assert_contains assert_nil instanceof gc_stats jit_stats memo_stats help help_search help_list T_POS T_NEG T_ZERO".split(),
}


def group_of(name):
    for g, names in NAMES_BY_GROUP.items():
        if name in names:
            return g
    for pre, g, _ in PREFIX:
        if name.startswith(pre):
            return g
    return "Other"


def describe(name, dead):
    d = DESC.get(name)
    if d is None:
        for pre, g, text in PREFIX:
            if name.startswith(pre):
                d = text
                break
    if d is None:
        d = "builtin (no one-line description written yet)"
    if name in dead and "not implemented" not in d:
        d += " (registered but not implemented)"
    return d


def main():
    src = open(os.path.join(CRATE, "src", "compiler.rs"), encoding="utf-8").read().split("\n")
    i = next(k for k, l in enumerate(src) if "const BUILTINS" in l)
    blk = []
    i += 1
    while not src[i].strip().startswith("];"):
        blk.append(re.sub(r"//.*", "", src[i]))  # comment words are not names
        i += 1
    names = []
    for n in re.findall(r'"([A-Za-z_0-9]+)"', "\n".join(blk)):
        if n not in names:
            names.append(n)
    # names owned by the net/AI modules (src/net_ai.rs `is_builtin`)
    extra = ["http_request"]
    for mod in ("http_serve", "http_metrics", "vec_builtins", "rag_builtins", "embed_builtins", "ai_cache", "log_builtins"):
        text = open(os.path.join(CRATE, "src", mod + ".rs"), encoding="utf-8").read()
        m = re.search(r"pub const NAMES: &\[&str\] = &\[(.*?)\];", text, re.S)
        extra += re.findall(r'"([A-Za-z_0-9]+)"', m.group(1))
    for n in extra:
        if n not in names:
            names.append(n)
    dead = set(open(os.path.join(CRATE, "parity", "REGISTERED_BUT_DEAD.txt"), encoding="utf-8").read().split())
    by = {g: [] for g in GROUPS}
    for n in names:
        by[group_of(n)].append(n)
    out = []
    out.append("# Killer standard library index\n")
    out.append("Generated by `docs/gen_stdlib_index.py` from `const BUILTINS` in `src/compiler.rs` "
               "and the NAMES tables of the net/AI modules (%d names). Do not edit by hand; regenerate. "
               "A name marked *registered but not implemented* would appear in the registry but fail when called "
               "(`parity/REGISTERED_BUT_DEAD.txt` lists them; it is empty now). "
               "Descriptions are one-liners, not full specifications: see `docs/LANGUAGE.md` for semantics and "
               "`parity/PARITY_REPORT.md` for what is verified.\n" % len(names))
    for g in GROUPS:
        if not by[g]:
            continue
        out.append("\n## %s\n" % g)
        out.append("| Name | Description |\n|------|-------------|")
        for n in sorted(by[g]):
            out.append("| `%s` | %s |" % (n, describe(n, dead)))
    with open(os.path.join(HERE, "STDLIB_INDEX.md"), "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(out) + "\n")
    print("wrote STDLIB_INDEX.md: %d names" % len(names))


if __name__ == "__main__":
    main()
