/* Controller v1.09 (lean: ring + alerts + settings, no Bluetooth tweaks; shim in the 0x18280 pad): relay the battery percentage (RAM 0x843415, refreshed by the ADC task in every mode) over the
   2.4 GHz link, in spare button-word bits: low 5 -> word bits 19-23, high 2 -> bits 29-30. L4/R4/Square (word 25-27)
   pass through r4 untouched. Replaces the scanner's finalize store (*0x84342c = r4) at 0xc8f0; the stock store of r4
   to 0x84344c that follows then carries the same bits. Same bit layout as 8bitdo-2c-re-flake's battery-ctrl, but the
   source is 0x843415, not 0x842e04 (that byte is written once, at Bluetooth init). r0 and r1 are dead at the hook. */
.section .tramp, "ax"
	tjl shim

.section .shim, "ax"
shim:
	tpush {lr}
	tloadr r0, batt_ptr
	tloadrb r0, [r0, #0]
	tmovs r1, #0x1f
	tand r1, r0
	tshftl r1, r1, #0x13
	tor r4, r1
	tshftr r0, r0, #5
	tmovs r1, #0x03
	tand r1, r0
	tshftl r1, r1, #0x1d
	tor r4, r1
	tloadr r0, bw_ptr
	tstorer r4, [r0, #0]
	tpop {pc}
	.balign 4
batt_ptr:	.word 0x843415
bw_ptr:	.word 0x84342c

/* Idle timer fix. The stock idle task (0xd190) counts ticks while the button word 0x84342c equals the previous copy
   0x843430, and restarts the count on any change. The battery bits above change with the percentage, which restarted
   the count (observed: power-off 15 min after each 1% step). This replaces its two loads at 0xd19e/0xd1a0 (r2 = *r6,
   r3 = *r5, then stock `cmp r2,r3`) with loads that clear bits 19-23 and 29-30. r0-r3 are free there; lr is saved. */
.section .tramp2, "ax"
	tjl idlecmp

.section .idle, "ax"
idlecmp:
	tloadr r2, [r6, #0]
	tloadr r3, [r5, #0]
	tloadr r1, mask
	tand r2, r1
	tand r3, r1
	tjex lr
	.balign 4
mask:	.word 0x9f07ffff
