; SPDX-License-Identifier: GPL-2.0-only
; DPTR-only XDATA startup for flat MS2130/MS2131 (SDCC mcs51).
;
; Derived from SDCC MCS51 runtime (crtxinit.asm, crtxclear.asm):
;   Copyright (C) 2004, Erik Petrich (GPL-2.0-or-later with linking exception)
; Modified 2026 by libre213x contributors for MS213x DPTR-only XDATA init:
; overrides mcs51.lib XINIT/XRAMCLEAR to avoid MOVX @Ri, __XPAGE, and P2
; (SPI CS# / mode strap) while preserving X:0x1FD0..0x1FFF and X:0x7F02.

	.module crt_ms213x

	DPL = 0x82
	DPH = 0x83

	.area HOME    (CODE)
	.area GSINIT0 (CODE)
	.area GSINIT1 (CODE)
	.area GSINIT2 (CODE)
	.area GSINIT3 (CODE)
	.area GSINIT4 (CODE)
	.area GSINIT5 (CODE)
	.area GSINIT  (CODE)
	.area GSFINAL (CODE)
	.area CSEG    (CODE)
	.area CONST   (CODE)
	.area XINIT   (CODE)
	.area COLD_RST (CODE)

	.globl s_XINIT
	.globl l_XINIT
	.globl s_XISEG
	.globl s_XSEG
	.globl l_XSEG

	.area GSINIT3 (CODE)

__mcs51_genXINIT::
	mov	r0,#l_XINIT
	mov	a,r0
	orl	a,#(l_XINIT >> 8)
	jz	00002$
	mov	r1,#((l_XINIT + 255) >> 8)
	mov	r2,#s_XINIT
	mov	r3,#(s_XINIT >> 8)
	mov	r4,#s_XISEG
	mov	r5,#(s_XISEG >> 8)
00001$:
	mov	DPL,r2
	mov	DPH,r3
	clr	a
	movc	a,@a+dptr
	inc	dptr
	mov	r2,DPL
	mov	r3,DPH
	mov	DPL,r4
	mov	DPH,r5
	movx	@dptr,a
	inc	dptr
	mov	r4,DPL
	mov	r5,DPH
	djnz	r0,00001$
	djnz	r1,00001$
00002$:

	.area GSINIT4 (CODE)

__mcs51_genXRAMCLEAR::
	mov	r0,#l_XSEG
	mov	a,r0
	orl	a,#(l_XSEG >> 8)
	jz	00004$
	mov	r1,#((l_XSEG + 255) >> 8)
	mov	dptr,#s_XSEG
	clr	a
00003$:
	movx	@dptr,a
	inc	dptr
	djnz	r0,00003$
	djnz	r1,00003$
00004$:

	.area CSEG    (CODE)

; SDCC 4.6.0 still emits `ljmp sdcc_atomic_maybe_rollback` for ISRs with calls
; under --norestartseqatomics; override with bare reti to avoid mcs51.lib pull.
sdcc_atomic_maybe_rollback::
	reti

	.area COLD_RST (CODE)

; Pinned at 0xFBE9 (0xFBE9..0xFBFF <= 0xFC00) above V2 Mask ROM so XDATA 0xFF11 = 0
; never remaps Mask ROM over the running PC before XDATA 0xFFFF = 1 fetches.
_crt_cold_reset_handoff::
	mov	dptr,#0xFF13
	clr	a
	movx	@dptr,a			; REG_V2_CPU_CLK_SEL = 0 (24 MHz XTAL)
	nop
	nop
	nop
	nop
	dec	dpl
	movx	@dptr,a			; REG_V2_RST_CTL (0xFF12) = 0
	dec	dpl
	movx	@dptr,a			; REG_V2_BOOT_REMAP (0xFF11) = 0
	mov	dpl,#0xFF		; DPH already 0xFF (3-byte minimal gap)
	inc	a
	movx	@dptr,a			; REG_V2_MCU_RESET (0xFFFF) = 1
00005$:
	sjmp	00005$
