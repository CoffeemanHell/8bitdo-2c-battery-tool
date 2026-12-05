SECTIONS {
  .shim 0x8350 : { *(.shim) }
  .tramp 0x74be : { *(.tramp) }
}
