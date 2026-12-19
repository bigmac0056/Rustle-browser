#!/usr/bin/env bash
# Run only on a disposable hosted runner. No credentials or host folders in the guest.
set -euo pipefail
[[ ${GITHUB_ACTIONS:-} == true && ${RUNNER_ENVIRONMENT:-} == github-hosted && -c /dev/kvm ]]
work=$(mktemp -d "$RUNNER_TEMP/rustle-vm-XXXXXXXX")
git bundle create "$work/source.bundle" HEAD
cd "$work"
sudo apt-get update -qq
sudo apt-get install -y --no-install-recommends qemu-system-x86 qemu-utils cloud-image-utils genisoimage seabios
version=20261215.640028
curl -fLsS --retry 3 "https://geo.mirror.pkgbuild.com/images/v$version/Arch-Linux-x86_64-cloudimg-$version.qcow2" -o arch.qcow2
echo '3de1de012f79d1a1f7b06be245563f37074f02502361016419e3dcb35e64cb29  arch.qcow2' | sha256sum -c -
qemu-img resize arch.qcow2 26G
ssh-keygen -q -t ed25519 -N '' -f guest
trap 'rm -- guest' EXIT
cat > user-data <<CLOUD
#cloud-config
users:
  - name: builder
    lock_passwd: true
    sudo: ALL=(ALL) NOPASSWD:ALL
    ssh_authorized_keys:
      - $(cat guest.pub)
ssh_pwauth: false
growpart:
  mode: auto
  devices: [/]
resize_rootfs: true
CLOUD
cloud-localds seed.img user-data
sudo qemu-system-x86_64 -enable-kvm -cpu host -smp 4 -m 9G -display none -monitor none \
  -serial file:boot.log -no-reboot -daemonize -pidfile "$work/vm.pid" \
  -drive file=arch.qcow2,format=qcow2,if=virtio -drive file=seed.img,format=raw,if=virtio \
  -nic user,model=virtio-net-pci,hostfwd=tcp:127.0.0.1:22222-:22
trap 'sudo kill "$(sudo cat vm.pid)" || true; rm -- guest' EXIT
guest() {
  ssh -i guest -o IdentitiesOnly=yes -o BatchMode=yes -o ConnectTimeout=4 \
    -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$work/known_hosts" \
    -p 22222 builder@127.0.0.1 "$@"
}
for _ in {1..60}; do
  if guest true 2>/dev/null; then break; fi
  sleep 3
done
guest 'sudo -n true; uname -m; df -h /; systemd-detect-virt --vm; cat /etc/os-release | head -3'
guest 'cat > source.bundle' < source.bundle
guest "sudo bash -se -- '$GITHUB_SHA'" <<'BOOT'
set -euo pipefail
printf '%s\n' 'Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch' > /etc/pacman.d/mirrorlist
pacman -Syu --needed --noconfirm git
git clone -q /home/builder/source.bundle /source
test "$(git -C /source rev-parse HEAD)" = "$1"
mkdir /verified
BOOT
rc=0
guest 'sudo env RUSTLE_DISPOSABLE_ARCH=vm bash /source/packaging/linux/arch-ci.sh gui' || rc=$?
if guest 'test -s /verified/rustle-0.1.0-4-x86_64.pkg.tar.zst'; then
  file=rustle-0.1.0-4-x86_64.pkg.tar.zst
  guest "cat /verified/$file" > "$work/$file"
  guest "cd /verified && sha256sum $file" | sha256sum -c -
  mv "$work/$file" "$RUNNER_TEMP/verified/"
fi
exit "$rc"
