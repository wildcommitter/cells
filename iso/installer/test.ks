# Unattended install for the test only.
text --non-interactive
zerombr
clearpart --all --initlabel --disklabel=gpt
autopart --noswap --type=btrfs
rootpw --lock
user --name=tester --groups=wheel --password=cells-test-only
bootc --source-imgref containers-storage:localhost/cells-host:test --target-imgref localhost/cells-host:test
reboot --eject
