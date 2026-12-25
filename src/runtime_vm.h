#ifndef CEESCRIPT_RUNTIME_VM_H
#define CEESCRIPT_RUNTIME_VM_H

#include <stddef.h>
#include <stdint.h>

typedef enum CsVmOpcode {
    CS_VM_PUSH_NUMBER,
    CS_VM_PUSH_BOOLEAN,
    CS_VM_PUSH_NULL,
    CS_VM_PUSH_STRING,
    CS_VM_LOAD,
    CS_VM_MAKE_ARRAY,
    CS_VM_INDEX,
    CS_VM_FILE_READ,
    CS_VM_CALL,
    CS_VM_METHOD_CALL,
    CS_VM_PROPERTY,
    CS_VM_NEGATE,
    CS_VM_BINARY,
    CS_VM_PRINT,
    CS_VM_POP,
    CS_VM_FILE_WRITE,
    CS_VM_FILE_CREATE,
    CS_VM_FILE_DELETE,
    CS_VM_FILE_RENAME,
    CS_VM_STORE,
    CS_VM_STORE_PRIVATE,
    CS_VM_EXIT,
    CS_VM_EXIT_APP,
    CS_VM_RETURN,
    CS_VM_INCREMENT,
    CS_VM_COMPOUND_ASSIGN,
    CS_VM_JUMP,
    CS_VM_JUMP_IF_FALSE
} CsVmOpcode;

typedef struct CsVmInstruction {
    CsVmOpcode opcode;
    double number;
    const char *text;
    size_t argument;
} CsVmInstruction;

typedef struct CsVmFunction {
    const char *name;
    const char *const *parameters;
    size_t parameter_count;
    const CsVmInstruction *code;
    size_t code_count;
} CsVmFunction;

typedef struct CsVmAlias {
    const char *alias;
    const char *target;
} CsVmAlias;

int cs_vm_run(
    const CsVmInstruction *code,
    size_t code_count,
    const CsVmFunction *functions,
    size_t function_count,
    const CsVmAlias *aliases,
    size_t alias_count,
    int argc,
    char **argv
);

#endif
