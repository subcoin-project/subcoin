# E34 · Maximum aggregate inputs

FMT-U1 offsets are decimal. Slots list presence, satoshis, creation height and coinbase flag.

Input length 44 bytes.
- Version at 0 is 1, spend height at 1 is 101.
- Slots at 5 and 19 are (1, 2100000000000000, 1, 0) and (1, 2100000000000000, 1, 0).
- Count at 33 is 2, keys at 34 and 35 are 1 and 0.
- Output at 36 is 2100000000000000 satoshis.

Result status at 0 is 6.
- Slots at 1 and 15 are (1, 2100000000000000, 1, 0) and (1, 2100000000000000, 1, 0).
- Undo at 29 and 43 is (0, 0, 0, 0) and (0, 0, 0, 0).
- Fee at 57 is 0 satoshis.

Reference observation `reject CheckTxInputs bad-txns-inputvalues-outofrange`.
