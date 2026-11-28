SHELL := bash

DISK ?=
YES ?= 0
export DISK YES

.PHONY: install install-image install-disk list-disks help

install:
	$(SHELL) install.sh install

install-image:
	$(SHELL) install.sh image

install-disk:
	$(SHELL) install.sh disk

list-disks:
	$(SHELL) install.sh list-disks

help:
	@printf '%s\n' \
	  'make install             Build and create build/LibraryOS-install.img' \
	  'make install DISK=PATH   Also write the image to a physical disk' \
	  'make install-image       Create only the install image' \
	  'make install-disk DISK=PATH' \
	  '                        Write only to a physical disk' \
	  'make list-disks          List physical disks' \
	  'Windows DISK is the disk Number, for example DISK=2.' \
	  'On Windows without GNU Make, use bash install.sh with the same arguments.'
