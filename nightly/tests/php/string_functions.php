<?php
// Taint through library string functions the default models cover: a regex replace that strips
// a pattern, and a path's last component.
$name = $_GET['name']; // Source

$stripped = preg_replace('/<(.*)s(.*)c(.*)r(.*)i(.*)p(.*)t/i', '', $name);
echo $stripped; // Sink

$file = basename($_GET['file']);
echo $file; // Sink
?>
