#
Wait for one change in watched/, then back up watched/important.txt.
file.watch returns the event type, not the changed filename, so this example
watches one known file. Create watched/ and backup/ before running it.
Run it again whenever you want to wait for the next change.
#
print "<bold><#73a7ff>Folder backup watcher</bold>";
print "Waiting for a change in watched/...";
event = file.watch("watched");
contents = file.read("watched//important.txt");
file.write("backup//important.txt" contents overwrite);
print "Detected event:";
print event;
print "Backup refreshed: backup/important.txt";
