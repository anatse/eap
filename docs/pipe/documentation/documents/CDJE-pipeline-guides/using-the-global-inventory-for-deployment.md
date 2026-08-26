# Использование globalinventory при развертывании

Globalinventory находится по пути
ansible/globalInventory, туда можно вынести общие для среды сервера
(Nginx, WebSphere MQ), которые будут использоваться при развертывании.

Эта инструкция связана с [Проверка inventory по белым спискам (списку серверов
полигона)](checking-inventory-by-whitelisting.md).

**В итоге предполагается два варианта использования globalinventory при развертывании:**

## 1. Использование при включенной функциональности проверки не установки на чужой КТС

Использование данной функциональности накладывает определенные ограничения и правила на заполнение локального inventory при развертывании.

Чтобы не ломать функциональность проверки, необходимо заполнять локальный следующим образом (например для Nginx):

```yaml
[all:vars]
# Имя кластера
was_cluster_name="EFS_Clu"
was_server_name="server1"

[dmgr:children]
dmgr_1
dmgr_2
dmgr_3
dmgr_4

[dmgr_1]
#manager
tklia-efs000612.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"
tklia-efs000613.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"

[dmgr_2]
#service
tklia-efs000614.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"
tklia-efs000615.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"

[dmgr_3]
#load
tklia-efs000616.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"
tklia-efs000617.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"

[dmgr_4]
#init
tklia-efs000616.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"
tklia-efs000617.vm.int.cloud.<host> ansible_user="{{ DMGR_SSH_USER }}" ansible_ssh_pass="{{ DMGR_SSH_PASS }}"

[was]
[dynamic_was]

[local]
localhost ansible_connection=local

[nginx_ui:children]
global_nginx_ui

[nginx_mm:children]
global_nginx_mm

[nginx_ii:children]
global_nginx_ii


[nginx_was_ii:children]
#somehosts

[nginx_was_ii_init:children]
#somehosts

[nginx_was_mm:children]
#somehosts

[nginx_was_ui:children]
#somehosts

[wmq_QMGR_INNER_P2_1:children]
global_wmq_QMGR_INNER_P2_1

[wmq_QMGR_INNER_P2_2:children]
global_wmq_QMGR_INNER_P2_2

[wmq_QMGR_INTER_P2_1:children]
global_wmq_QMGR_INTER_P2_1

[wmq_QMGR_INTER_P2_2:children]
gloabl_wmq_QMGR_INTER_P2_2


[hosts:children]
dmgr
was
local
nginx_ii
nginx_mm
nginx_ui
wmq_QMGR_INNER_P2_1
wmq_QMGR_INNER_P2_2
wmq_QMGR_INTER_P2_1
wmq_QMGR_INTER_P2_2

[secure:children]
dmgr
was
local
nginx_ii
nginx_mm
nginx_ui
wmq_QMGR_INNER_P2_1
wmq_QMGR_INNER_P2_2
wmq_QMGR_INTER_P2_1
wmq_QMGR_INTER_P2_2
```

Важно, чтобы в `:children` была ссылка с названием `global_<имя группы>`.
> Проверка на правильное название группы будет включена в `release/D-01.038.xx-xxxx`

В globalinventory соответственно:

```yaml
# ==================== NGINX ====================

[global_nginx_ui]

vck3-s615-ir7-mqs002.vm.mos.cloud.<host> ansible_user="{{ MQ_SSH_USER }}" ansible_ssh_pass="{{ MQ_SSH_PASS }}"

[global_nginx_ii]
vck3-s615-ngx003.vm.mos.cloud.<host> ansible_user="{{ NGINX_IAG_SSH_USER }}" ansible_ssh_pass="{{ NGINX_IAG_SSH_PASS }}"


[global_nginx_mm]

vck3-s615-ir6-mqs002.vm.mos.cloud.<host> ansible_user="{{ MQ_SSH_USER }}" ansible_ssh_pass="{{ MQ_SSH_PASS }}"

#и тд указываются все группы с хостами

# ================================================

[hosts_to_deploy]
# some stuff

[hosts_to_deploy:children]

global_nginx_ui

global_nginx_mm

global_nginx_ii

#и тд указываются все глобальные группы


devops_test_fp_core

#указывать группу nginx_ii:children не нужно

[devops_test_fp_core]
ouiefs-7087.vm.mos.cloud.<host>
ouiefs-7086.vm.mos.cloud.<host>
```

## 2. Использование при отключенной функциональности проверки не установки на чужой КТС

Необходимо в globalinventory указать общие сервера среды:

```yaml
[nginx_ui]
ouiefs-7083.vm.mos.cloud.<host> ansible_user="nginx-iag" ansible_ssh_private_key_file="{{ nginx_ssh_creds }}"

[nginx_ii]
ouiefs-7082.vm.mos.cloud.<host> ansible_user="nginx-iag" ansible_ssh_private_key_file="{{ nginx_ssh_creds }}"
```

В локальном inventory необходимо указать в `hosts:children` все те группы, которые были указаны в globalinventory:

```yaml
[hosts:children]
local
nginx_ui
nginx_ii
```

Если в локальном inventory приложения не указаны Nginx группы, то они будут браться исключительно из globalinventory.

Если в локальном inventory приложения указаны Nginx группы, то они будут суммироваться с теми, которые указаны в globalinventory.
