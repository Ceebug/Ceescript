#
Generate a cryptographically secure hexadecimal token.
Use the arrow keys to choose its byte length, then press Enter.
The token is saved to generated-secret.txt and is not printed.
Keep that file private because it contains a usable secret.
#
byteCount = listInput("16", "24", "32");
token = random.secure(byteCount);
file.write("generated-secret.txt" token overwrite);
print "<bold><#73a7ff>Ceescript token generator</bold>";
print "Selected byte count:";
print byteCount;
print "Token saved to generated-secret.txt.";
