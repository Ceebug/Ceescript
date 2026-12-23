#
A small persistent task-entry CLI.
Choose a category, enter a task, and append it to todo.txt.
The in-memory array demonstrates push, splice, indexing, and length.
#
file.write("todo.txt" "" append);
savedTasks = file.read("todo.txt");
print "<bold><#73a7ff>Saved tasks</bold>";
print savedTasks;

category = listInput("Personal", "Work", "School");
task = input("Enter your task");
tasks = [category];
tasks.push(task);

file.write("todo.txt" tasks[0] append);
file.write("todo.txt" ": " append);
file.write("todo.txt" tasks[1] append);
file.write("todo.txt" "/n" append);

print "<#73a7ff>Task saved</#73a7ff>";
print "Array entries: (tasks.length())";
print "Task:";
print tasks[1];

tasks.splice(0, 1);
print "Task entries remaining in the array: (tasks.length())";
