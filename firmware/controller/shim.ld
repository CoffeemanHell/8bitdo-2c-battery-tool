SECTIONS {
  .shim 0x18280 : { *(.shim) }
  .idle 0x182a8 : { *(.idle) }
  .tramp 0xc8f0 : { *(.tramp) }
  .tramp2 0xd19e : { *(.tramp2) }
}
