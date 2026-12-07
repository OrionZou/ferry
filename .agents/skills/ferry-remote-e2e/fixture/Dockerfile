# A disposable SSH host for testing Ferry's remote hosts and ferry-remote end to end.
# The firewall tools are there to test ferry-remote opening its UDP port (ufw/firewalld).
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      openssh-server sudo ufw iptables firewalld python3-dbus iproute2 \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash tester && echo 'tester:ferry-test-pw' | chpasswd \
    && usermod -aG sudo tester && mkdir -p /run/sshd /home/tester/.ssh \
    && touch /home/tester/.hushlogin && chown -R tester:tester /home/tester/.ssh
# The public key is copied in by `start` when the container starts, so fixtures with different
# keys can share the image.
CMD ["/usr/sbin/sshd", "-D", "-e"]
