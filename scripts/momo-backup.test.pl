#!/usr/bin/perl
# macOS only. All data lives in this test's own temporary home.
use strict;
use warnings;
use Cwd qw(getcwd);
use File::Path qw(make_path);
use File::Spec;
use File::Temp qw(tempdir);
use FindBin;
use Socket qw(AF_UNIX SOCK_STREAM sockaddr_un);
use Test::More;

plan skip_all => 'macOS only' unless $^O eq 'darwin';
require "$FindBin::Bin/momo-backup.command";

my $tmp = tempdir(DIR => $ENV{MOMO_SCRATCH_DIR} // File::Spec->tmpdir, CLEANUP => 1);
my $home = "$tmp/home";
my $out = "$tmp/저장 폴더";
local $ENV{HOME} = $home;
my $db = "$home/.momo/bots/test";
my $profile = "$home/Library/Application Support/momo";
my $gone = "$home/.momo/bots/gone";
my $legacy = "$home/.omp/bots/old";
my $web = "$home/Library/WebKit/com.seuput.momo/WebsiteDataStore";
make_path($db, $gone, $legacy, $profile, $web, "$home/.omp/agent", "$home/momo/chats/empty", $out,
    "$home/Library/Application Support/ai-memory", "$home/.omp/bots", "$home/.omp/work",
    "$home/Library/WebKit/momo-shell/WebsiteDataStore");
sub write_data {
    my ($path, $text) = @_;
    open my $file, '>', $path or die $!;
    print {$file} $text or die $!;
    close $file or die $!;
}
sub read_data {
    open my $file, '<', $_[0] or die $!;
    local $/;
    return scalar <$file>;
}
sub children {
    opendir my $dir, $_[0] or die $!;
    return sort grep { $_ ne '.' && $_ ne '..' } readdir $dir;
}
# What the app compares for a bot folder on macOS (directory_identity in base/src/fs/disk.rs).
sub identity { return command('/usr/bin/stat', '-f', '%d:%i:%FB', $_[0]) }
for ('', '-wal', '-shm', '-journal') { write_data("$db/fake.db$_", "test$_") }
write_data("$profile/.hidden", "a\0b");
make_path("$profile/control");
write_data("$profile/control/ordinary.sock", 'regular file');
{
    # A relative bind keeps sun_path short even under a long runner scratch path.
    my $cwd = getcwd();
    chdir "$profile/control" or die $!;
    socket(my $socket, AF_UNIX, SOCK_STREAM, 0) or die $!;
    bind($socket, sockaddr_un('control.sock')) or die $!;
    close $socket or die $!;
    chdir $cwd or die $!;
}
write_data("$web/cookies", 'fake');
write_data("$home/.omp/agent/한 글", 'test');
symlink('../../..', "$db/loop") or die $!;
symlink('missing', "$db/broken") or die $!;
my $before = inventory($home);

# Simulate process lists at the OS boundary. There is no skip switch in the tool.
my $real_command = \&command;
my $process = 'Momo';
no warnings qw(redefine once);
local *command = sub {
    return "/bin/sh\n/Applications/Example App/$process" if $_[0] eq '/bin/ps';
    return $real_command->(@_);
};
sub run_tool {
    local @ARGV = @_;
    my $lines = '';
    open my $log, '>', \$lines or die $!;
    local *STDOUT = $log;
    my $status = main();
    return ($status, $lines);
}
sub fails {
    my ($why, $reason, $destination) = @_;
    my ($status, $lines) = run_tool('--backup', $destination // $out);
    is($status, 1, $why);
    like($lines, $reason, 'reason reported');
    unlike($lines, qr/검증 성공/, 'no success message');
}

my ($size_status, $size) = run_tool('--size');
is($size_status, 0, 'size works with Momo running');
like($size, qr/파일 8개/, 'counts ordinary files only');
like($size, qr/용량 확인 완료.*통신 소켓 1개 제외/, 'size reports the socket');
for my $name (qw(Momo momo-core momo-shell ai-memory)) {
    $process = $name;
    fails("refuse $name", qr/실행 중.*\Q$name\E/);
}
$process = 'momo-backup.command';
{
    my $temp_home = "$tmp/linked";
    make_path($temp_home);
    symlink("$home/.omp", "$temp_home/.omp") or die $!;
    local $ENV{HOME} = $temp_home;
    fails('parent symlink', qr/원본 경로에 링크/);
}
{
    my $temp_home = "$tmp/empty";
    make_path($temp_home);
    local $ENV{HOME} = $temp_home;
    fails('no sources', qr/폴더가 없습니다/);
}
{
    local *volume = sub { (1, 4096) };
    fails('insufficient space', qr/공간이 부족/);
}
{
    my $info = '<key>FilesystemType</key><string>exfat</string>';
    local *command = sub {
        return '/dev/disk1s1 1000 1 999 1% /' if $_[0] eq '/bin/df';
        return $info if $_[0] eq '/usr/sbin/diskutil';
        return '/bin/sh';
    };
    fails('unsupported disk', qr/exFAT/);
    $info = '<key>FilesystemType</key><string>apfs</string><key>GlobalPermissionsEnabled</key><false/>';
    fails('ownership disabled', qr/소유권이 꺼져.*소유권이 켜진 디스크/);
}
fails('destination inside source', qr/원본 폴더 밖/, $db);
is_deeply([children($out)], [], 'no destination created by preflight');
is(inventory($home)->{digest}, $before->{digest}, 'sources unchanged');
my ($status, $report) = run_tool('--backup', $out);
is($status, 0, 'copy completed') or diag $report;
like($report, qr/검증 성공.*통신 소켓 1개 제외.*\n\z/, 'final line reports skipped socket');
my ($name) = children($out);
like($name, qr/^Momo-Mac-[0-9A-F-]+$/i, 'published folder');
my $copy = "$out/$name";
is((stat $copy)[2] & 0777, 0700, 'private root');
is((stat "$copy/profile/.hidden")[2] & 0777, 0600, 'private file');
is(read_data("$copy/profile/.hidden"), "a\0b", 'hidden file');
ok(-S "$profile/control/control.sock", 'original socket untouched');
ok(!lstat("$copy/profile/control/control.sock"), 'no socket copied');
is(read_data("$copy/profile/control/ordinary.sock"), 'regular file', 'extension alone is not a socket');
is(read_data("$copy/webkit/cookies"), 'fake', 'WebKit data');
ok(-d "$copy/chats/empty", 'empty subdirectory');
is(readlink("$copy/dot-momo/bots/test/loop"), '../../..', 'preserved loop');
is(readlink("$copy/dot-momo/bots/test/broken"), 'missing', 'preserved broken link');
is(inventory($home)->{digest}, $before->{digest}, 'copy leaves sources intact');
{
    my $real_copy = \&copy_file;
    local *copy_file = sub {
        $real_copy->(@_);
        unlink $_[1] or die $! if $_[1] =~ /fake\.db-wal$/;
    };
    fails('file missing during copy', qr/검증 실패/);
}
is(scalar(grep { /\.partial$/ } children($out)), 1, 'failed copy remains incomplete');
is_deeply([grep { !/\.partial$/ } children($out)], [$name], 'previous backup intact');
# Follow the restore guide. Everything below changed after the backup.
my %kept = map { $_ => identity($_) } "$home/.momo/bots", $db, $legacy;
my $lost = identity($gone);
write_data("$db/fake.db", 'newer');
write_data("$db/.added", 'later file');
write_data("$db/fake.db-wal", 'TEST-wal');
my $mtime = (stat "$copy/dot-momo/bots/test/fake.db-wal")[9];
utime($mtime, $mtime, "$db/fake.db-wal") or die $!;
unlink "$db/fake.db-shm" or die $!;
make_path("$home/.momo/bots/later/memory", "$legacy/later");
rmdir $gone or die $!;

# Step 2 keeps the current state with the tool itself.
($status, $report) = run_tool('--backup', $out);
is($status, 0, 'current state saved') or diag $report;
my ($current) = grep { !/\.partial$/ && $_ ne $name } children($out);
is(read_data("$out/$current/dot-momo/bots/test/$_->[0]"), $_->[1], "newer $_->[0] retained")
    for ['fake.db', 'newer'], ['.added', 'later file'];

# Step 3 runs the exact commands from the guide.
my @commands = read_data("$FindBin::Bin/../docs/momo-backup.md") =~ /^```sh\n(.*?)^```/ms
    ? split(/\n/, $1) : ();
is(scalar(@commands), 2, 'guide has both bot folder commands');
sub restore_bots {
    my $cwd = getcwd();
    chdir $_[0] or die $!;
    my @results = map { system('/bin/sh', '-c', $_) } @commands;
    chdir $cwd or die $!;
    return @results;
}
my $live = inventory("$home/.momo")->{digest};
{
    open my $stderr, '>&', \*STDERR or die $!;
    open STDERR, '>', '/dev/null' or die $!;
    my ($result) = restore_bots($tmp);
    open STDERR, '>&', $stderr or die $!;
    isnt($result, 0, 'wrong folder is an error');
}
is(inventory("$home/.momo")->{digest}, $live, 'wrong folder deletes nothing');
is_deeply([restore_bots($copy)], [0, 0], 'bot folder commands');
is(identity($_), $kept{$_}, "same folder identity $_") for sort keys %kept;
ok(-d $gone, 'missing bot folder comes back');
isnt(identity($gone), $lost, 'but as a new folder');

# Step 4 moves every other live folder aside and copies to a vacant path.
my $roots = roots($home);
is_deeply([sort keys %$roots],
    [qw(ai-memory chats dot-momo omp-agent omp-bots omp-work profile webkit webkit-old)], 'all default locations');
for my $label (sort keys %$roots) {
    my $path = $roots->{$label};
    if ($label !~ /^(?:dot-momo|omp-bots)$/) {
        rename($path, "$path.saved") or die $!;
        is(system('/bin/cp', '-Rp', "$copy/$label", $path), 0, "restore $label");
    }
    is(inventory($path)->{digest}, inventory("$copy/$label")->{digest}, "restored inventory $label");
}
ok(-S "$profile.saved/control/control.sock", 'old socket left with moved-aside profile');
ok(!lstat("$profile/control/control.sock"), 'no socket restored');
is(read_data("$profile/control/ordinary.sock"), 'regular file', 'regular .sock file restored');
for ('', '-wal', '-shm', '-journal') { is(read_data("$db/fake.db$_"), "test$_", "restored fake.db$_") }
done_testing();
