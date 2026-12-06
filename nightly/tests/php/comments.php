<?php
// A comment first inside parentheses does not hide the expression after it.
$tainted = $_GET['input']; // Source

if ( // a note before the condition
    $first = $tainted
) {
    echo $first; // Sink
}

if (/* c */ exec($tainted)) { // Sink
}

if (!$tainted) {
} elseif (/* c */ $second = $tainted) {
    passthru($second); // Sink
}

$third = (/* c */ $tainted);
echo $third; // Sink
?>
