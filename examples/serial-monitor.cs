#
Read a short message from a serial device, then send a response.
Change the device path for your board and operating system:
COM3 on Windows, //dev//ttyUSB0 on Linux, or //dev//cu.usbserial-* on macOS.
#
port = "//dev//ttyUSB0";
baudRate = 9600;
print "<bold><#73a7ff>Serial monitor</bold>";
print "Reading up to 128 bytes...";
received = serial.read(port baudRate 128);
print "Received:";
print received;
status = serial.write(port baudRate "hello from Ceescript");
print "Serial write result:";
print status;
