<?php
// The PHP dynamic oracle: runs a regression case for real and records which sinks tainted data
// reaches. `cargo xtask regression` loads this with `auto_prepend_file`; see docs/php.md and
// xtask/src/oracle/php.rs.
//
// Sources: every superglobal element the case names with a literal key (`$_GET['id']`) holds a
// marker string, `§T:_GET.id§`, which string operations carry along. Sinks: the functions named
// in CTADL_ORACLE_SINKS, which xtask disables with `disable_functions` so that this file can
// define them, and `echo`/`print`, seen through an output buffer. A call to a sink named in
// CTADL_ORACLE_RECORD whose arguments contain a marker is a flow. With Xdebug loaded, the lines
// the case executed are recorded too.
//
// The report goes to the file named by CTADL_ORACLE_OUT, in the shape xtask/src/oracle/mod.rs
// gives. `source_line` and `path` are null: a superglobal source has no line of its own.

namespace {
    final class CtadlOracle
    {
        public static string $script = '';
        public static array $flows = [];
        public static string $status = 'ok';
        /** The sinks whose flows are recorded. */
        public static array $record = [];

        public static function markers(string $text): array
        {
            preg_match_all('/§T:([^§]*)§/u', $text, $m);
            return array_values(array_unique($m[1]));
        }

        /** Records a flow for each marker in `$value`, which sink `$sink` received at `$line`. */
        public static function hit(string $sink, int $arg, mixed $value, int $line): void
        {
            if (!in_array($sink, self::$record, true)) {
                return;
            }
            try {
                $text = is_string($value) ? $value : print_r($value, true);
            } catch (\Throwable $e) {
                $text = '';
            }
            foreach (self::markers($text) as $source) {
                self::$flows[] = [
                    'source' => $source,
                    'source_line' => null,
                    'sink' => $sink,
                    'sink_line' => $line,
                    'arg' => $arg,
                    'path' => null,
                ];
            }
        }

        /** The line in the case that called the sink. */
        public static function caller_line(array $trace): int
        {
            foreach ($trace as $frame) {
                if (($frame['file'] ?? '') === self::$script) {
                    return $frame['line'] ?? 0;
                }
            }
            return 0;
        }

        public static function report(): void
        {
            while (ob_get_level() > 0) {
                ob_end_flush();
            }
            $executed = [];
            if (function_exists('xdebug_get_code_coverage')) {
                foreach (xdebug_get_code_coverage()[self::$script] ?? [] as $line => $hit) {
                    if ($hit > 0) {
                        $executed[] = $line;
                    }
                }
                sort($executed);
            }
            $flows = array_values(array_unique(array_map('json_encode', self::$flows)));
            $out = getenv('CTADL_ORACLE_OUT') ?: 'php://stderr';
            file_put_contents($out, json_encode([
                'status' => self::$status,
                'flows' => array_map(fn ($f) => json_decode($f, true), $flows),
                'executed' => $executed,
            ], JSON_UNESCAPED_UNICODE) . "\n");
        }
    }

    CtadlOracle::$script = realpath($_SERVER['SCRIPT_FILENAME']);
    CtadlOracle::$record = explode(',', getenv('CTADL_ORACLE_RECORD') ?: '');

    // Sources.
    $src = file_get_contents(CtadlOracle::$script);
    preg_match_all(
        '/\$(_GET|_POST|_COOKIE|_REQUEST|_SERVER|_ENV|_FILES)\s*\[\s*[\'"]([^\'"]+)[\'"]\s*\]/',
        $src,
        $m,
        PREG_SET_ORDER
    );
    foreach ($m as [$_, $global, $key]) {
        $GLOBALS[$global][$key] = "§T:{$global}.{$key}§";
    }
    unset($src, $m, $_, $global, $key);

    // Sinks.
    foreach (array_filter(explode(',', getenv('CTADL_ORACLE_SINKS') ?: '')) as $sink) {
        if (in_array($sink, ['echo', 'print'], true) || function_exists($sink)) {
            continue;
        }
        eval("function $sink(...\$args) {
            foreach (\$args as \$i => \$a) {
                CtadlOracle::hit('$sink', \$i, \$a,
                    CtadlOracle::caller_line(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS)));
            }
            return '';
        }");
    }
    // `echo` and `print` write output; the frame that wrote it is the one on top while the
    // handler runs (a chunk size of 1 flushes after every write).
    ob_start(function (string $buf) {
        if ($buf !== '') {
            CtadlOracle::hit('echo', 0, $buf,
                CtadlOracle::caller_line(debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS)));
        }
        return '';
    }, 1);

    set_exception_handler(function (\Throwable $e) {
        CtadlOracle::$status = 'error: ' . get_class($e) . ': ' . $e->getMessage();
    });
    register_shutdown_function([CtadlOracle::class, 'report']);
    if (function_exists('xdebug_start_code_coverage')) {
        xdebug_start_code_coverage();
    }
}
