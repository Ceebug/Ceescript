#
UDP ping peer for window B.
Run udp-ping.cs in a second terminal. Window B listens on port 9002
and sends its reply to port 9001 on localhost.
#
socket = net.udp.open(9002);
print "Waiting for a message from window A...";
message = net.udp.receive(socket 1024);
print "Message received:";
print message;
reply = input("Reply to window A");
net.udp.send(socket reply "127.0.0.1" 9001);
net.close(socket);
