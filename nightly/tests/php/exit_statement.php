<?php
// `exit` and `die` end the script: a flow before one is reported, and the code after one never
// runs, whichever statement form stops it.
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

echo $tainted; // Sink: runs before the script stops
exit;
echo $tainted;
?>
