#
UDP ping sender for window A.
Run udp-ping-peer.cs in a second terminal. Window A listens on port 9001
and sends to port 9002 on localhost.
#
socket = net.udp.open(9001);
message = input("Message to send to window B");
net.udp.send(socket message "127.0.0.1" 9002);
print "Waiting for a reply...";
reply = net.udp.receive(socket 1024);
print "Reply received:";
print reply;
net.close(socket);
