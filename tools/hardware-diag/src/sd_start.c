/* ARMv4T: enter directly in ARM state or switch from Thumb via BX PC. */
__attribute__((naked,section(".text.entry"))) void entry(void) {
    __asm__ volatile(".word 0xe1a0e00e\nb sd_main\n.space 24\n.word 0x46c04778\nb sd_main");
}

void __aeabi_memclr4(void *ptr,unsigned int bytes) {
    volatile unsigned char *p=ptr;
    while (bytes--) *p++=0;
}
