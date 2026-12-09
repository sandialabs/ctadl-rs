<?php
// `exit`, `die` and calls that never return end the script: a flow before one is reported, and
// the code after one never runs, whichever form stops it; a flow past a call that can return is
// real. Every function is analyzed, so each case is a function of its own; the calls at the end
// run the real flows.
$tainted = $_GET['input']; // Source

// Never called: each sink follows an `exit` or `die` in its own body.
function stops_with_code() {
    exit(1);
    echo $_GET['input'];
}
function stops_with_die() {
    die;
    exec($_GET['input']);
}
function stops_with_die_message() {
    die('stopped');
    passthru($_GET['input']);
}

function stop() {           // every path exits, so it never returns
    exit;
}
function stop_after($m) {   // never returns: it calls only stop()
    echo $m;                // before the stop: real
    stop();
}
function maybe_stop($c) {   // can return
    if ($c) {
        exit;
    }
}
function reads_then_stops() {
    $z = $_GET['z'];
    stop();
    return $z;              // never reached
}
// wp_die has no body here: it never returns by the PHP default models.
function branch_user() {
    if ($_GET['a']) {
        $x = $_GET['x'];
        stop();
    }
    echo $x;                // past stop() on the branch that set $x: false
}
function branch_model() {
    if ($_GET['a']) {
        $y = $_GET['y'];
        wp_die('no');
    }
    echo $y;                // past wp_die on the branch that set $y: false
}
function branch_maybe() {
    if ($_GET['a']) {
        $w = $_GET['w'];
        maybe_stop(false);
    }
    echo $w;                // maybe_stop can return: real
}
function or_die() {
    $f = trim('x') or die('cannot open');
    echo $_GET['c'];        // `or die` stops only when trim's result is falsy: real
}
function caller() {
    echo reads_then_stops(); // never returns: false
}
function same_block() {
    stop_after($_GET['m']);
    echo $_GET['d'];        // past stop_after(): false
}

echo $tainted; // Sink: runs before the script stops
or_die();
branch_maybe();
// same_block() never returns, so it runs last. It is behind an `if` so that the `exit` stays
// reachable and is what cuts the last echo.
if ($_GET['stop']) {
    same_block();
}
exit;
echo $tainted;
?>
