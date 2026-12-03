# D-Bus для Fedora Kata initrd

Fedora собирает гостевой Kata initrd на базе systemd. В локальном образе были
`dbus.socket` и `dbus-daemon`, но не было `dbus.service`. После добавления
service CRI всё ещё падал с `Connection reset by peer`: урезанный initrd
содержал пользователя `dbus`, но не содержал `root` в `/etc/passwd`.
Гостевой `dbus-daemon` завершался с `Unknown username "root"`. После
восстановления этой записи обнаружился второй дефект: `Type=dbus` оставлял
сервис в состоянии `activating`, и PID 1 не регистрировал имя
`org.freedesktop.systemd1`; вызовы создания cgroup scope истекали по таймауту.
С `Type=exec` service становится active, PID 1 регистрирует имя и отвечает на
D-Bus `Ping`. Модуль добавляет только недостающую запись `root` и исправленный
system-bus service. Agent требует готовый `dbus.socket`; daemon стартует через
штатную socket activation при первом подключении. Это исправление относится
только к гостевой Kata VM, не к D-Bus хоста.

Обычный Kubernetes Pod добавляет виртуальную сетевую карту. Хотя
`virtio_net.ko` уже был в initrd, он не загружался автоматически: в живой VM
оставался только `lo`, а RPC `UpdateInterface` не завершался. Ручной
`modprobe virtio_net` немедленно создавал `eth0`; drop-in теперь загружает
модуль до запуска агента.

Установите и пересоберите образ скриптом из корня репозитория:

```bash
sudo bash scripts/rebuild-local-kata-initrd-with-dbus.sh
```

Скрипт сохраняет активный initrd и устанавливает файлы модуля только в
Kata/dracut-пути. Он проверяет, что новый initrd содержит service, agent
ordering drop-in, автозагрузку `virtio_net` и записи `root`/`dbus`. После этого требуется отдельный
Kubernetes smoke-test; сам успешный rebuild доказательством работы Kata не
считается.

Проверка полного пути Kubernetes → CRI → Kata с реальным гостевым `eth0`:

```bash
bash scripts/test-local-kata-runtime.sh platform-dev
```

Скрипт создаёт один ограниченный по ресурсам Pod, проверяет `Ready`, гостевое
ядро и совпадение IP интерфейса с Pod IP, затем удаляет только этот Pod.
