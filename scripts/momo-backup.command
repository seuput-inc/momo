#!/usr/bin/perl
# Standalone macOS backup. Keep filenames (including non-UTF-8 names) as raw bytes.
use strict;
use warnings;
use Cwd qw(abs_path);
use Digest::SHA;
use Fcntl qw(:DEFAULT :mode);
use POSIX qw(strftime);

sub command {
    my (@args) = @_;
    open my $pipe, '-|', @args or die "$args[0] 실행 실패\n";
    local $/;
    my $result = <$pipe>;
    close $pipe or die "$args[0] 실행 실패 또는 취소\n";
    die "$args[0] 결과 없음\n" unless length $result;
    $result =~ s/\n\z//;
    return $result;
}

sub check_stopped {
    my %running;
    for (split /\n/, command('/bin/ps', '-Aww', '-o', 'comm=')) {
        $running{$1} = 1 if m{(?:^\s*|/)(momo|momo-shell|momo-tauri-shell|momo-core|ai-memory)$}i;
    }
    die "실행 중인 프로그램을 종료한 뒤 다시 시도하세요 — " . join(', ', sort keys %running) . "\n"
        if %running;
}

sub volume {
    my ($folder, $allow_unowned) = @_;
    my $df = command('/bin/df', '-kP', $folder);
    my ($device, $free) = $df =~ m{^(/dev/disk\S+)\s+\d+\s+\d+\s+(\d+)\s+}m;
    die "로컬 Mac 디스크를 선택하세요.\n" unless $device;
    my $info = command('/usr/sbin/diskutil', 'info', '-plist', $device);
    die "exFAT 등에서는 사용자 전용 권한을 보장할 수 없습니다. APFS 또는 Mac OS 확장 디스크를 선택하세요.\n"
        unless $info =~ m{<key>FilesystemType</key>\s*<string>(?:apfs|hfs)</string>};
    if ($info =~ m{<key>GlobalPermissionsEnabled</key>\s*<false/>}) {
        die "디스크 소유권이 꺼져 있어 다른 사용자의 접근을 막을 수 없습니다. 소유권이 켜진 디스크를 선택하세요.\n"
            unless $allow_unowned && $info =~ m{<key>FilesystemType</key>\s*<string>apfs</string>};
    } elsif ($info !~ m{<key>GlobalPermissionsEnabled</key>\s*<true/>}) {
        die "소유권 설정을 확인할 수 없습니다. 소유권이 켜진 디스크를 선택하세요.\n";
    } elsif ($allow_unowned) {
        die "소유권이 켜져 있습니다. --allow-unowned 없이 다시 실행하세요.\n";
    }
    my ($block) = $info =~ m{<key>VolumeAllocationBlockSize</key>\s*<integer>(\d+)</integer>};
    die "디스크 할당 단위를 확인할 수 없습니다.\n" unless $block;
    return ($free * 1024, $block);
}

sub roots {
    my ($home) = @_;
    my %paths = (
        profile => 'Library/Application Support/momo',
        'dot-momo' => '.momo',
        'ai-memory' => 'Library/Application Support/ai-memory',
        chats => 'momo/chats',
        'omp-agent' => '.omp/agent',
        'omp-bots' => '.omp/bots',
        'omp-work' => '.omp/work',
        webkit => 'Library/WebKit/com.seuput.momo/WebsiteDataStore',
        'webkit-old' => 'Library/WebKit/momo-shell/WebsiteDataStore',
    );
    my %found;
    ROOT: for my $label (sort keys %paths) {
        my $path = $home;
        for (split '/', $paths{$label}) {
            $path .= "/$_";
            unless (lstat $path) {
                next ROOT if $!{ENOENT};
                die "$path 확인 실패 — $!\n";
            }
            die "원본 경로에 링크가 있습니다 — $path\n" if -l _;
            die "폴더가 아닙니다 — $path\n" unless -d _;
        }
        $found{$label} = $path;
    }
    die "복사할 Momo 폴더가 없습니다.\n" unless %found;
    return \%found;
}

# Compare directory identities to catch nested destinations through aliases or case changes.
sub check_destination {
    my ($folder, $roots) = @_;
    my %ids;
    for my $path (values %$roots) {
        my @s = lstat $path or die "$path 확인 실패 — $!\n";
        $ids{"$s[0]-$s[1]"} = 1;
    }
    while (length $folder) {
        my @s = stat $folder or die "$folder 확인 실패 — $!\n";
        die "원본 폴더 밖을 선택하세요.\n" if $ids{"$s[0]-$s[1]"};
        $folder =~ s{/[^/]*$}{};
    }
}

sub copy_file {
    my ($from, $to, $mode, $mtime) = @_;
    sysopen my $in, $from, O_RDONLY | O_NOFOLLOW or die "$from 열기 실패 — $!\n";
    sysopen my $out, $to, O_WRONLY | O_CREAT | O_EXCL, 0600 or die "$to 생성 실패 — $!\n";
    while (1) {
        my $length = read $in, my $bytes, 1024 * 1024;
        die "$from 읽기 실패 — $!\n" unless defined $length;
        last unless $length;
        print {$out} $bytes or die "$to 쓰기 실패 — $!\n";
    }
    close $in or die "$from 읽기 실패 — $!\n";
    close $out or die "$to 쓰기 실패 — $!\n";
    chmod(0600 | ($mode & 0100), $to) or die "$to 권한 설정 실패 — $!\n";
    utime($mtime, $mtime, $to) or die "$to 수정 시각 보존 실패 — $!\n";
}

# Match only dedicated credentials at known roots. Never drop a namesake in
# an attachment, a conversation or a bot. OMP agent.db also holds settings.
sub login_file {
    my ($path) = @_;
    # A crash can leave the atomic writer's staged file (base/src/disk/tree.rs).
    $path =~ s/\.\d+-\d+\.tmp\z//i;
    return $path =~ m{\A(?:
        profile/accounts/(?:
            codex/[^/]+/(?:(?:\.reauth-login|login_[^/]+)/)?auth\.json
          | claude_code/[^/]+/\.credentials\.json
          | antigravity/[^/]+/(?:login_[^/]+/)?\.gemini/antigravity-cli/antigravity-oauth-token
          | \.vault/(?:master\.key|[^/]+\.enc)
          | omp/[^/]+/auth\.json
        )
      | profile/(?:control/token|remote-identity\.json|web-serve-secret\.json|update-token\.bin|safe-storage\.key)
      | dot-momo/mcp-auth\.json
      | omp-agent/auth\.json
      | ai-memory/(?:auth\.json|auth-token|auth-header|auth-tokens/[^/]+)
    )\z}ix;
}

sub write_exclusions {
    my ($partial, $excluded) = @_;
    my $path = "$partial/excluded-login-files.txt";
    sysopen my $out, $path, O_WRONLY | O_CREAT | O_EXCL, 0600 or die "$path 생성 실패 — $!\n";
    for my $name (@$excluded) {
        # Keep one path per line even for unusual filenames.
        my $line = $name;
        $line =~ s/([\\\x00-\x1f\x7f])/sprintf("\\x%02X", ord $1)/ge;
        print {$out} "$line\n" or die "$path 쓰기 실패 — $!\n";
    }
    close $out or die "$path 쓰기 실패 — $!\n";
}

# Stream a sorted inventory into a digest instead of writing a manifest to the system disk.
sub walk {
    my ($state, $from, $relative, $to) = @_;
    my @s = lstat $from or die "$from 확인 실패 — $!\n";
    my ($mode, $size) = @s[2, 7];
    if (defined $state->{filter} && !S_ISDIR($mode) && login_file($state->{filter} . $relative)) {
        push @{$state->{excluded}}, $state->{filter} . $relative;
        return;
    }
    # A forced shutdown can leave a socket inode. It has no restorable data.
    if (S_ISSOCK($mode)) {
        $state->{sockets}++;
        return;
    }
    my $digest = $state->{digest};
    $digest->add($relative, "\0");
    $state->{entries}++;
    if (S_ISDIR($mode)) {
        $digest->add("d\0");
        if (defined $to) {
            mkdir($to, 0700) or die "$to 생성 실패 — $!\n";
        }
        opendir my $dir, $from or die "$from 열기 실패 — $!\n";
        $! = 0;
        my @names = readdir $dir;
        die "$from 목록 읽기 실패 — $!\n" if $!;
        closedir $dir or die "$from 닫기 실패 — $!\n";
        for my $name (sort @names) {
            next if $name eq '.' || $name eq '..';
            walk($state, "$from/$name", "$relative/$name", defined $to ? "$to/$name" : undef);
        }
    } elsif (S_ISREG($mode)) {
        $state->{files}++;
        $state->{bytes} += $size;
        $digest->add("f$size\0");
        copy_file($from, $to, $mode, $s[9]) if defined $to;
    } elsif (S_ISLNK($mode)) {
        my $link = readlink $from;
        die "$from 링크 읽기 실패 — $!\n" unless defined $link;
        $state->{links}++;
        $digest->add("l$link\0");
        if (defined $to) {
            symlink($link, $to) or die "$to 링크 보존 실패 — $!\n";
        }
    } else {
        die "복사할 수 없는 특수 파일 — $from\n";
    }
}

sub inventory {
    my ($path, $to, $filter) = @_;
    my $state = { files => 0, bytes => 0, entries => 0, links => 0, sockets => 0,
                  filter => $filter, excluded => [],
                  digest => Digest::SHA->new(256) };
    walk($state, $path, '', $to);
    $state->{digest} = $state->{digest}->hexdigest;
    return $state;
}

sub verify {
    my ($name, $before, $after) = @_;
    for (qw(files bytes links digest)) {
        die "$name 검증 실패 — 원본 변경 또는 복사 누락\n" if $before->{$_} ne $after->{$_};
    }
}

sub backup_name {
    return 'Momo-Mac-' . strftime('%Y%m%d-%H%M%S', localtime) . '-' . command('/usr/bin/uuidgen');
}

sub backup {
    my ($home, $mode, $folder, $option) = @_;
    my $copy = $mode eq '--backup';
    my $allow_unowned = defined $option;
    die "--backup /Volumes/BACKUP --allow-unowned 처럼 저장할 폴더의 전체 경로를 지정하세요.\n"
        if $allow_unowned && !($copy && $option eq '--allow-unowned' && $folder =~ m{^/});
    check_stopped() if $copy;
    my $roots = roots($home);
    if ($copy && !defined $folder) {
        $folder = command('/usr/bin/osascript', '-e',
            'POSIX path of (choose folder with prompt "Momo 복원본을 저장할 드라이브나 폴더를 선택하세요")');
    }
    if (defined $folder) {
        $folder = abs_path($folder);
        die "저장 폴더를 확인하세요.\n" unless defined $folder && -d $folder;
        check_destination($folder, $roots);
    }

    if ($allow_unowned) {
        print "주의 — 이 드라이브를 연결할 수 있는 사람은 복원본을 읽을 수 있습니다 ($folder).\n";
        print "인증 전용 파일은 제외하지만 OMP agent.db, 설정, 웹 데이터와 대화에 키나 토큰이 남을 수 있습니다.\n";
    }
    my (%before, $bytes, $files, $entries, $sockets);
    print "파일 수와 크기를 확인하고 있습니다.\n";
    for my $name (sort keys %$roots) {
        my $s = $before{$name} = inventory($roots->{$name}, undef, $allow_unowned ? $name : undef);
        $files += $s->{files};
        $bytes += $s->{bytes};
        $entries += $s->{entries};
        $sockets += $s->{sockets};
        print "$name  파일 $s->{files}개  $s->{bytes} B  링크 $s->{links}개\n";
        print "임시 통신 소켓 $s->{sockets}개 제외\n" if $s->{sockets};
    }
    my ($free, $block) = defined $folder ? volume($folder, $allow_unowned) : (undef, 4096);
    my $needed = $bytes + $entries * ($block + 1024) + 64 * 1024 * 1024;
    printf "필요 공간 약 %.2f GiB (%d B, 여유분 포함)", $needed / 2**30, $needed;
    printf " / 사용 가능 %.2f GiB (%d B)", $free / 2**30, $free if defined $free;
    print "\n";
    die "저장 공간이 부족합니다. 다른 드라이브를 선택하세요.\n" if defined $free && $free < $needed;
    return "용량 확인 완료 — 파일 $files개, $bytes B, 통신 소켓 $sockets개 제외" unless $copy;

    check_stopped();
    my $final = "$folder/" . backup_name();
    die "같은 이름의 복원본이 있습니다.\n" if lstat($final) || !$!{ENOENT};
    my $partial = "$final.partial";
    mkdir($partial, 0700) or die "저장 폴더 생성 실패 — $!\n";
    # An inherited ACL can grant more than mode 0700. Remove it before writing any user data.
    system('/bin/chmod', '-N', $partial) == 0 or die "상속 권한 제거 실패\n";
    my @s = lstat $partial;
    die "저장 폴더 권한을 설정할 수 없습니다.\n"
        unless @s && S_ISDIR($s[2]) && ($s[2] & 0777) == 0700 && ($allow_unowned || $s[4] == $>);
    print "복사와 검증이 끝날 때까지 Momo를 실행하지 마세요.\n";
    my $skipped = 0;
    my @excluded;
    for my $name (sort keys %$roots) {
        check_stopped();
        my $copied = inventory($roots->{$name}, "$partial/$name", $before{$name}{filter});
        verify($name, $before{$name}, $copied);
        push @excluded, @{$copied->{excluded}};
        $skipped += $copied->{sockets};
    }
    my $now = roots($home);
    die "원본 폴더 구성이 변경됐습니다.\n" unless keys %$now == keys %$roots;
    for my $name (sort keys %$roots) {
        die "$name 원본 폴더가 사라졌습니다.\n" unless exists $now->{$name};
        verify($name, $before{$name}, inventory($now->{$name}, undef, $before{$name}{filter}));
        # Never filter the destination. An unexpected credential must fail verification.
        verify($name, $before{$name}, inventory("$partial/$name"));
    }
    if ($allow_unowned) {
        write_exclusions($partial, \@excluded);
        printf "로그인 관련 파일 %d개 제외 — excluded-login-files.txt\n", scalar @excluded;
    }
    check_stopped();
    die "같은 이름의 복원본이 있습니다.\n" if lstat($final) || !$!{ENOENT};
    rename($partial, $final) or die "저장 완료 실패 — $!\n";
    return "복사 및 검증 성공 — 파일 $files개, $bytes B, 통신 소켓 $skipped개 제외 — $final";
}

sub main {
    umask 0077;
    $| = 1;
    my $interactive = !@ARGV;
    if ($interactive) {
        print "Momo 복원본 만들기\n1  복사 (저장 폴더 선택)\n2  용량만 확인\n번호를 입력하고 Enter를 누르세요. ";
        my $answer = <STDIN> // '';
        @ARGV = ($answer =~ /^1$/ ? '--backup' : $answer =~ /^2$/ ? '--size' : '');
    }
    my $result = eval {
        die "1 또는 2를 선택하세요.\n" unless @ARGV <= 3 && $ARGV[0] =~ /^--(?:backup|size)$/;
        die "사용자 홈 폴더를 확인하세요.\n" unless ($ENV{HOME} // '') =~ m{^/} && -d $ENV{HOME};
        backup($ENV{HOME}, @ARGV);
    };
    my $error = $@;
    $error =~ s/[\r\n]+/ /g;
    print $error ? "실패 — $error (.partial 폴더는 복원에 사용하지 마세요.)\n" : "$result\n";
    if ($interactive && -t STDIN) {
        print "Enter를 누르면 종료합니다. ";
        scalar <STDIN>;
    }
    return $error ? 1 : 0;
}

exit main() unless caller;
1;
