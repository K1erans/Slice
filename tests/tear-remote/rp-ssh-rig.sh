#!/bin/bash
# Starts the rp-ssh rig: a user-mode sshd on 127.0.0.1 with temp keys, a deliberately hostile
# ssh_config and its own ssh-agent. Prints the path of an env file to `source` before running
# rp-ssh. Stop it with: kill "$RP_SSHD_PID" "$RP_AGENT_PID"; rm -rf "$RP_DIR"
set -e
D=$(mktemp -d "${TMPDIR:-/tmp}/rpssh.XXXXXX")
mkdir -p $D/home $D/bin $D/ctl
for k in host_key alt_key client_key other_key; do ssh-keygen -q -t ed25519 -N '' -f $D/$k; done
ssh-keygen -q -t rsa -b 2048 -N '' -f $D/host_rsa
cp $D/client_key.pub $D/authorized_keys
PORT=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')
FWD=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')
: > $D/stdout_pre; : > $D/stdout_post; : > $D/stderr_pre; : > $D/banner_ssh; echo bash > $D/shell
cat > $D/wrap.sh <<W
#!/bin/bash
D=$D
{ echo "\$\$ AGENT=\${SSH_AUTH_SOCK:-} DISPLAY=\${DISPLAY:-} TTY=\${SSH_TTY:-} CMD=\$SSH_ORIGINAL_COMMAND"; } >> \$D/session.log
export HOME=\$D/home
cd \$D/home
cat \$D/stderr_pre >&2
shell=\$(cat \$D/shell)
case \$shell in
 bash)  cat \$D/stdout_pre; exec -a -bash /usr/bin/bash -c "\$SSH_ORIGINAL_COMMAND";;
 sh)    cat \$D/stdout_pre; exec -a sh /usr/bin/bash --posix -c "\$SSH_ORIGINAL_COMMAND";;
 noisy) cat \$D/stdout_pre; printf 'NOISY SHELL v1 \$0=%s\n' "\$0"; exec /usr/bin/bash -c "\$SSH_ORIGINAL_COMMAND";;
 post)  cat \$D/stdout_pre; /usr/bin/bash -c "\$SSH_ORIGINAL_COMMAND"; rc=\$?; cat \$D/stdout_post; exit \$rc;;
esac
W
chmod +x $D/wrap.sh
cat > $D/sshd_config <<C
Port $PORT
ListenAddress 127.0.0.1
HostKey $D/host_key
HostKey $D/host_rsa
AuthorizedKeysFile $D/authorized_keys
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
PidFile $D/sshd.pid
StrictModes no
LogLevel DEBUG1
ForceCommand $D/wrap.sh
Banner $D/banner_ssh
AllowTcpForwarding yes
AllowAgentForwarding yes
X11Forwarding yes
PerSourcePenalties no
MaxStartups 200:30:300
PermitTTY yes
C
cat > $D/proxy.sh <<P
#!/bin/bash
printf '%s\n' "\$*" >> $D/proxy.log
exec socat - TCP:127.0.0.1:$PORT
P
chmod +x $D/proxy.sh
# hostile user config: tries to loosen everything the hardening options must hold
cat > $D/ssh_config <<C
Host *
  ProxyCommand $D/proxy.sh %n %h %p
  HostKeyAlias rp-ssh-host
  IdentityFile $D/client_key
  IdentitiesOnly yes
  UserKnownHostsFile $D/known_hosts
  GlobalKnownHostsFile /dev/null
  User $(id -un)
  ForwardAgent yes
  ForwardX11 yes
  LocalForward 127.0.0.1:$FWD 127.0.0.1:22
  RemoteForward 127.0.0.1:19999 127.0.0.1:22
  DynamicForward 127.0.0.1:19998
  ControlMaster auto
  ControlPath $D/ctl/%C
  ControlPersist 10m
  StrictHostKeyChecking accept-new
  BatchMode no
  ServerAliveInterval 0
  ConnectTimeout 0
  RequestTTY yes
  ForwardX11Trusted yes
  SendEnv *
C
cat > $D/bin/ssh <<B
#!/bin/bash
exec /usr/bin/ssh -F $D/ssh_config "\$@"
B
chmod +x $D/bin/ssh
echo "rp-ssh-host $(cut -d' ' -f1,2 $D/host_key.pub)" > $D/known_hosts
echo "rp-ssh-host $(cut -d' ' -f1,2 $D/host_key.pub)" > $D/known_hosts.good
echo "rp-ssh-host $(cut -d' ' -f1,2 $D/alt_key.pub)" > $D/known_hosts.changed
: > $D/known_hosts.unknown
# a real ssh-agent for the forwarding checks
ssh-agent -a $D/agent.sock > $D/agent.env
SSH_AUTH_SOCK=$D/agent.sock ssh-add -q $D/client_key
/usr/bin/sshd -D -f $D/sshd_config -E $D/sshd.log </dev/null >/dev/null 2>&1 &
echo $! > $D/sshd.main.pid
for i in $(seq 100); do python3 -c "import socket;socket.create_connection(('127.0.0.1',$PORT),1)" 2>/dev/null && break; sleep 0.1; done
cat > $D/env.out <<E
export RP_DIR=$D
export RP_PORT=$PORT
export RP_FWD=$FWD
export RP_SSHD_PID=$(cat $D/sshd.main.pid)
export RP_AGENT_PID=$(sed -n 's/^SSH_AGENT_PID=\([0-9]*\);.*/\1/p' $D/agent.env)
export SSH_AUTH_SOCK=$D/agent.sock
export PATH=$D/bin:\$PATH
E
echo $D/env.out
