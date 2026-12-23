#
Launch the executable path supplied as the first command-line argument.
Wait for Ctrl+C, then terminate and reap the child process.
Usage: process-runner <executable-path>
#
program = args.get(0);
child = process.start(program);
print "Process started. Press Ctrl+C to request shutdown.";
received = signal.wait("interrupt");
print "Interrupt received:";
print received;
process.kill(child);
process.wait(child);
print "Child process stopped.";
