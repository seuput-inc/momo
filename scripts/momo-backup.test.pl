#!/usr/bin/perl
# macOS only. All data lives in this test's own temporary home.
use strict;
use warnings;
use File::Path qw(make_path);
use File::Spec;
use File::Temp qw(tempdir);
use FindBin;
use Test::More;

plan skip_all => 'macOS only' unless $^O eq 'darwin';
require "$FindBin::Bin/momo-backup.command";

my $tmp = tempdir(DIR => $ENV{MOMO_SCRATCH_DIR} // File::Spec->tmpdir, CLEANUP => 1);
my $home = "$tmp/home";
my $out = "$tmp/저장 폴더";
local $ENV{HOME} = $home;
my $db = "$home/.momo/bots/test";
my $profile = "$home/Library/Application Support/momo";
my $web = "$home/Library/WebKit/com.seuput.momo/WebsiteDataStore";
make_path($db, $profile, $web, "$home/.omp/agent", "$home/momo/chats/empty", $out,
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
for ('', '-wal', '-shm', '-journal') { write_data("$db/fake.db$_", "test$_") }
write_data("$profile/.hidden", "a\0b");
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
like($size, qr/파일 7개/, 'counts ordinary files only');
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
    local *command = sub {
        return '/dev/disk1s1 1000 1 999 1% /' if $_[0] eq '/bin/df';
        return '<key>FilesystemType</key><string>exfat</string>' if $_[0] eq '/usr/sbin/diskutil';
        return '/bin/sh';
    };
    fails('unsupported disk', qr/exFAT/);
}
fails('destination inside source', qr/원본 폴더 밖/, $db);
is_deeply([children($out)], [], 'no destination created by preflight');
is(inventory($home)->{digest}, $before->{digest}, 'sources unchanged');
my ($status, $report) = run_tool('--backup', $out);
is($status, 0, 'copy completed') or diag $report;
my ($name) = children($out);
like($name, qr/^Momo-Mac-[0-9A-F-]+$/i, 'published folder');
my $copy = "$out/$name";
is((stat $copy)[2] & 0777, 0700, 'private root');
is((stat "$copy/profile/.hidden")[2] & 0777, 0600, 'private file');
is(read_data("$copy/profile/.hidden"), "a\0b", 'hidden file');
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
# Follow the restore guide: move each live folder aside and copy to a vacant path.
write_data("$db/fake.db", 'newer');
my $roots = roots($home);
is_deeply([sort keys %$roots],
    [qw(ai-memory chats dot-momo omp-agent omp-bots omp-work profile webkit webkit-old)], 'all default locations');
for my $label (sort keys %$roots) {
    my $path = $roots->{$label};
    rename($path, "$path.saved") or die $!;
    is(system('/bin/cp', '-Rp', "$copy/$label", $path), 0, "restore $label");
    is(inventory($path)->{digest}, inventory("$copy/$label")->{digest}, 'restored inventory');
}
is(read_data("$home/.momo.saved/bots/test/fake.db"), 'newer', 'newer data retained');
for ('', '-wal', '-shm', '-journal') { is(read_data("$db/fake.db$_"), "test$_", "restored fake.db$_") }
done_testing();
