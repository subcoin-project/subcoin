# Script stack effects · R-SCR-BASE-08 · S1

This supplement to [TASK-SCR-BASE](../tasks/TASK-SCR-BASE.md) covers active BASE opcodes after decoding and the disabled-opcode tests. Use the same effects for these instructions in WITNESS_V0. Evaluate Script separately for each invocation. No host reads or writes occur. See Bitcoin Core 6574cb40869b96b9ffc79c19dc8f4e467d60f321, src/script/interpreter.cpp lines 36–49 and 410–1244, src/script/script.h lines 71–264 and 350–390, and src/hash.h lines 24–59. Line numbers below refer to the interpreter.

## Example format

Apply EvalScript to raw script bytes with empty main, alternate and conditional stacks, no flags and BASE. There is no final truth test. Inputs and outputs use ASCII with LF records. CSV columns are id,script_hex,error,stack. Scripts use lowercase hex, at most 10,000 bytes in the examples. Report OK or the first error without SCRIPT_ERR_. Use a dash for an empty stack or an error. Otherwise join bottom-to-top lowercase hex items with dots and use _ for the empty byte string. Ignore intermediate mutations on failure. The compact answer to one test is ERROR SPACE STACK.

## Dispatch and order

- OP-E01. Decode direct pushes and PUSHDATA first. Byte 00 pushes an empty item. Byte 4f pushes 81. Bytes 51 through 60 push one byte equal to opcode minus 50 hex. Byte 50 is reserved. IF (63), NOTIF (64), ELSE (67), ENDIF (68), VERIF (65) and VERNOTIF (66) follow R-SCR-BASE-04 and 05. For a malformed push report BAD_OPCODE. For any unhandled active opcode report BAD_OPCODE. Check combined depth at most 1,000 after each completed step or fail STACK_SIZE. No Tapscript OP_SUCCESS processing here.
- OP-E02. NOPs have no effect with flags off. With the matching lock flag enabled, dispatch b1 and b2 to TASK-SCR-65 and TASK-SCR-112. Policy flags are out of scope.
- OP-E03. Read each required operand before removing it. CastToBool returns false for empty, all zero or only the last byte 80 with all other bytes zero. Return 01 for true and the empty item for false.
- OP-E04. Require the operands on the left of each row before conversion. Short main stack fails INVALID_STACK_OPERATION. FROMALTSTACK needs one alternate item or fails INVALID_ALTSTACK_OPERATION. PICK and ROLL need two main items before decoding depth. Pop depth, then require 0 ≤ depth < remaining count or fail INVALID_STACK_OPERATION. Zero selects the top. ROLL removes the selected item before pushing it back.
- OP-E05. EQUAL compares exact bytes including sign and redundant leading magnitude bytes. Both VERIFY variants consume both operands on success.
- OP-E06 and OP-E07. After depth checks decode numeric inputs left to right, including PICK and ROLL depth. More than four bytes fails SCRIPTNUM. With flags off allow nonminimal forms. Decode little-endian magnitude with sign in the top bit of the last byte. Negative zero equals zero. Use signed 64-bit arithmetic. Encode zero as empty. For other results emit the shortest little-endian absolute value. Append 00 if the high bit is set, then set the final high bit for a negative result. A five-byte result can stay on the stack but fails subsequent numeric decoding. Comparisons return the boolean encoding above.
- OP-E08. Hash the operand verbatim. HASH160 is RIPEMD160 of SHA256. HASH256 is SHA256 twice. Keep digest bytes in output order.
- OP-E09. Only an executed separator moves the byte cursor past that instruction and records its zero-based opcode position. Count instructions in inactive branches and each push as one instruction, excluding payload bytes from the count. No stack output alone can verify this position. Signature and witness dispatch need separate checks.

## Opcode Specification (Bottom to Top)
| Group | Opcode and Hex | Stack Transition | Effect and Error Notes | Eval Lines |
| --- | --- | --- | --- | --- |
| `OP-E02` | `OP_NOP` 61, NOP1–10 b0–b9 | ( -- ) | b1 and b2 require their lock flags off | 519–526, 561–566, 595–601 |
| `OP-E03` | `OP_VERIFY` `0x69` | `(x -- )` | Pop if `CastToBool(x)` else `SCRIPT_ERR_VERIFY` | 653-665 |
| `OP-E03` | `OP_RETURN` `0x6a` | `( -- )` | Unconditional `SCRIPT_ERR_OP_RETURN` | 667-671 |
| `OP-E04` | `OP_TOALTSTACK` `0x6b` | `(x -- )`, `alt( -- x)` | Move main top to alt top | 677-684 |
| `OP-E04` | `OP_FROMALTSTACK` `0x6c` | `( -- x)`, `alt(x -- )` | Move alt top to main top (`INVALID_ALTSTACK_OPERATION`) | 686-693 |
| `OP-E04` | `OP_2DROP` `0x6d` | `(x1 x2 -- )` | Drop top 2 items | 695-703 |
| `OP-E04` | `OP_2DUP` `0x6e` | `(x1 x2 -- x1 x2 x1 x2)` | Duplicate top 2 items | 705-715 |
| `OP-E04` | `OP_3DUP` `0x6f` | `(x1 x2 x3 -- x1 x2 x3 x1 x2 x3)` | Duplicate top 3 items | 717-729 |
| `OP-E04` | `OP_2OVER` `0x70` | `(x1 x2 x3 x4 -- x1 x2 x3 x4 x1 x2)` | Copy pair below top pair | 731-741 |
| `OP-E04` | `OP_2ROT` `0x71` | `(x1 x2 x3 x4 x5 x6 -- x3 x4 x5 x6 x1 x2)` | Rotate third pair to top | 743-754 |
| `OP-E04` | `OP_2SWAP` `0x72` | `(x1 x2 x3 x4 -- x3 x4 x1 x2)` | Swap top two pairs | 756-764 |
| `OP-E04` | `OP_IFDUP` `0x73` | `(x -- x x)` or `(x -- x)` | Duplicate iff `CastToBool(x)` | 766-775 |
| `OP-E04` | `OP_DEPTH` `0x74` | `( -- len)` | Push `CScriptNum(len(stack)).getvch()` | 777-783 |
| `OP-E04` | `OP_DROP` `0x75` | `(x -- )` | Drop top item | 785-792 |
| `OP-E04` | `OP_DUP` `0x76` | `(x -- x x)` | Duplicate top item | 794-802 |
| `OP-E04` | `OP_NIP` `0x77` | `(x1 x2 -- x2)` | Remove second-from-top item | 804-811 |
| `OP-E04` | `OP_OVER` `0x78` | `(x1 x2 -- x1 x2 x1)` | Copy second-from-top item to top | 813-821 |
| `OP-E04` | `OP_PICK` `0x79` | `(xn ... x0 n -- xn ... x0 xn)` | Copy depth `n` after popping `n` | 823-839 |
| `OP-E04` | `OP_ROLL` `0x7a` | `(xn ... x0 n -- ... x0 xn)` | Move depth `n` to top after popping `n` | 823-839 |
| `OP-E04` | `OP_ROT` `0x7b` | `(x1 x2 x3 -- x2 x3 x1)` | Rotate third-from-top to top | 841-851 |
| `OP-E04` | `OP_SWAP` `0x7c` | `(x1 x2 -- x2 x1)` | Swap top 2 items | 853-860 |
| `OP-E04` | `OP_TUCK` `0x7d` | `(x1 x2 -- x2 x1 x2)` | Insert copy of top below second-from-top | 862-870 |
| `OP-E04` | `OP_SIZE` `0x82` | `(x -- x len)` | Push `CScriptNum(len(x)).getvch()` | 873-881 |
| `OP-E05` | `OP_EQUAL` `0x87` | `(x1 x2 -- bool)` | Push `vchTrue` if byte-equal else `vchFalse` | 887-913 |
| `OP-E05` | `OP_EQUALVERIFY` `0x88` | `(x1 x2 -- )` | Pop if byte-equal else `SCRIPT_ERR_EQUALVERIFY` | 887-913 |
| `OP-E06` | `OP_1ADD` `0x8b`, `OP_1SUB` `0x8c`, `OP_NEGATE` `0x8f`, `OP_ABS` `0x90` | `(x -- out)` | `bn+1`, `bn-1`, `-bn`, `abs(bn)` via `getvch()` | 919-943 |
| `OP-E06` | `OP_NOT` `0x91`, `OP_0NOTEQUAL` `0x92` | `(x -- out)` | `bn==0`, `bn!=0` as `CScriptNum(bool).getvch()` | 919-943 |
| `OP-E07` | `OP_ADD` `0x93`, `OP_SUB` `0x94`, `OP_MIN` `0xa3`, `OP_MAX` `0xa4` | `(x1 x2 -- out)` | `bn1+bn2`, `bn1-bn2`, `min(bn1,bn2)`, `max(bn1,bn2)` | 945-1000 |
| `OP-E07` | `OP_BOOLAND` `0x9a`, `OP_BOOLOR` `0x9b` | `(x1 x2 -- out)` | `bn1!=0 and bn2!=0`, `bn1!=0 or bn2!=0` via `getvch()` | 945-1000 |
| `OP-E07` | `OP_NUMEQUAL` `0x9c`, `OP_NUMNOTEQUAL` `0x9e` | `(x1 x2 -- out)` | `bn1==bn2`, `bn1!=bn2` via `getvch()` | 945-1000 |
| `OP-E07` | `OP_NUMEQUALVERIFY` `0x9d` | `(x1 x2 -- )` | Pop if `bn1==bn2` else `SCRIPT_ERR_NUMEQUALVERIFY` | 945-1000 |
| `OP-E07` | `OP_LESSTHAN` `0x9f`, `OP_GREATERTHAN` `0xa0`, `OP_LESSTHANOREQUAL` `0xa1`, `OP_GREATERTHANOREQUAL` `0xa2` | `(x1 x2 -- out)` | `bn1<bn2`, `bn1>bn2`, `bn1<=bn2`, `bn1>=bn2` | 945-1000 |
| `OP-E07` | `OP_WITHIN` `0xa5` | `(x min max -- bool)` | `vchTrue` if `min<=x and x<max` else `vchFalse` | 1002-1016 |
| `OP-E08` | `OP_RIPEMD160` `0xa6`, `OP_SHA1` `0xa7`, `OP_HASH160` `0xa9` | `(in -- hash20)` | 20-byte `RIPEMD160`, `SHA1`, `CHash160` digest | 1022-1046 |
| `OP-E08` | `OP_SHA256` `0xa8`, `OP_HASH256` `0xaa` | `(in -- hash32)` | 32-byte `SHA256`, `CHash256` digest | 1022-1046 |
| `OP-E09` | `OP_CODESEPARATOR` `0xab` | `( -- )` | Set `pbegincodehash = pc`, `m_codeseparator_pos = opcode_pos` | 1048-1057 |
