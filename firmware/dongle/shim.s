/* Dongle v1.03: relay controller battery (RF[5]>>3 | RF[6]&0x60) and L4/R4/Square into the XInput wire
   report (as 8bitdo-2c-re-flake's batt-l4r4 mod), and also send the battery as HID report 2 on EP2 (0x82),
   which the 310a config's interface 1 declares but the stock dongle never sends on.
   Hook: the report[19]=0x10 store at 0x74be. r4 = RF frame, r6 = XInput wire buffer. r0-r3 are free there. */
.section .tramp, "ax"
	tjl shim

.section .shim, "ax"
shim:
	tpush {lr}
	tloadrb r3, [r4, #5]
	tshftr r3, r3, #3
	tloadrb r2, [r4, #6]
	tmovs r1, #0x60
	tand r1, r2
	tor r3, r1
	tstorerb r3, [r6, #17]
	tmovs r1, #0x0e
	tand r2, r1
	tstorerb r2, [r6, #18]
	tcmp r3, #0
	tjeq done
	tcmp r3, #100
	tjhi done
	tloadr r0, ep_base
	tloadrb r1, [r0, #18]
	tmovs r2, #1
	tand r1, r2
	tjne done
	tmovs r1, #0
	tstorerb r1, [r0, #2]
	tmovs r2, #2
	tstorerb r2, [r0, #10]
	tstorerb r1, [r0, #10]
	tstorerb r1, [r0, #10]
	tstorerb r3, [r0, #10]
	tmovs r2, #1
	tstorerb r2, [r0, #18]
done:
	tpop {pc}
	.align 2
ep_base:
	.word 0x800110
