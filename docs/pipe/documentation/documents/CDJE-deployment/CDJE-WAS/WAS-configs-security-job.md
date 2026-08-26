# Описание конфигурационных файлов создания ресурсов на WAS

## WAS_FPI_COMMON_ALL

| Настройка conf                                             | Настройка на WAS                                                                                                                                                                                                                                      |
| ---------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| **Common.object**                                                                                                                                                                                                                                                                                                  |
| `jdbcProvider_Oracle`                                      | `WAS` → `JDBC` → `JDBC providers`                                                                                                                                                                                                                     |
| `websphere.common.object.threadpool_Default`               | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `Default`                                                                                                                                         |
| `websphere.common.object.threadpool_ORB.thread.pool`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `ORB.thread.pool`                                                                                                                                 |
| `websphere.common.object.threadpool_WebContainer`          | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `WebContainer`                                                                                                                                    |
| `websphere.common.object.threadpool_SIBJMSRAThreadPool`    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `SIBJMSRAThreadPool`                                                                                                                              |
| `websphere.common.object.threadpool_WMQJCAResourceAdapter` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `WMQJCAResourceAdapter`                                                                                                                           |
| `websphere.common.object.sessions`                         | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Session management`                                                                                                                                               |
| `websphere.common.object.logFiles`                         | `WAS` → `Troubleshooting` → `Logs and trace` → `servers1` → `JVM Logs` → `System.out` → `Maximum Size`                                                                                                                                                |
| `websphere.common.object.jvm`                              | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value`                                       |
| `websphere.common.object.heapSize`                         | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Maximum heap size`                                                                |
| `websphere.common.object.enableStartupEJB`                 | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `EJB container`                                                                                                                                                    |
| `websphere.common.object.groupName`                        | `WAS` → `Users and Groups` → `Manage Users`                                                                                                                                                                                                           |
| `websphere.common.object.logging`                          | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Logging and tracing`                                                                                                                                              |
| `websphere.common.object.listenerProps`                    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Message listener service` → `listenerProp`                                                                                                                        |
| `websphere.common.object.jvmCustomPropForChain`            | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Web Container Settings` → `Web container transport chains` → `WCInboundDefault` → `HTTP inbound channel (HTTP_2)` → `Custom properties` → `EnableBuildBackupList` |
| `websphere.common.object.pmi`                              | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)`                                                                                                                      |
| **Thread pools**                                                                                                                                                                                    |
| `threadPoolName.thread.pool.maximumSize`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `threadPoolName` → `Minimum Size`              |
| `threadPoolName.thread.pool.minimumSize`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `threadPoolName` → `Maximum Size`              |
| `threadPoolName.thread.pool.inactivityTimeOut` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Thread pools` → `threadPoolName` → `Thread inactivity timeout` |
| **Sessions**                                                                                                                                 |
| `sessions.invalidationTimeout`     | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Session management` |
| `sessions.maxInMemorySessionCount` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Session management` |
| **logFiles**                                                                                                                                                                         |
| `log.files.rotation.outputRolloverSize`           | `WAS` → `Troubleshooting` → `Logs and trace` → `servers1` → `JVM Logs` → `System.out` → `Maximum Size`                           |
| `log.files.rotation.outputMaxNumberOfBackupFiles` | `WAS` → `Troubleshooting` → `Logs and trace` → `servers1` → `JVM Logs` → `System.out` → `Maximum Number of Historical Log Files` |
| `log.files.rotation.errorRolloverSize`            | `WAS` → `Troubleshooting` → `Logs and trace` → `servers1` → `JVM Logs` → `System.err` → `Maximum Size`                           |
| `log.files.rotation.errorMaxNumberOfBackupFiles`  | `WAS` → `Troubleshooting` → `Logs and trace` → `servers1` → `JVM Logs` → `System.err` → `Maximum Number of Historical Log Files` |
| **JVM**                                                                                                                                                                                                                                                                                          |
| `jvm.parameters.TEMAGCCollector.gclog.path`                                    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.com.ibm.jsse2.disableSSLv3`                                    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.com.ibm.security.jgss.debug`                                   | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.com.ibm.security.krb5.Krb5Debug`                               | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.com.ibm.tivoli.itcam.toolkit.ai.runtimebuilder.enable.rebuild` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.objectgrid.client.props`                                       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.client.encoding.override`                                      | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| `jvm.parameters.file.encoding`                                                 | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Custom properties` → `param_name` → `Value` |
| **heapSize**                                                                                                                                                                                                              |
| `jvm.parameters.maxHeapSize`     | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Maximum heap size` |
| `jvm.parameters.initialHeapSize` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Java and Process Management` → `Process definition` → `Java Virtual Machine` → `Initial heap size` |
| **http/https**                                                                                                                                                |
| `txns.service.httpProxyPrefix.protocol` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Web container transport chains` |
| `txns.service.httpProxyPrefix.port`     | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Web container transport chains` |
| `txns.service.httpProxyPrefix.enabled`  | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Web container transport chains` |
| **PMIService**                                                                                                                                                                   |
| `pmi.enabled`     | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)` → `Custom monitoring level` |
| `pmi.action`      | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)` → `Custom monitoring level` |
| `pmi.duration`    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)` → `Custom monitoring level` |
| `pmi.logFileSize` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)` → `Custom monitoring level` |
| `pmi.numLogFiles` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)` → `Custom monitoring level` |
| `pmi.logFileName` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Performance Monitoring Infrastructure (PMI)` → `Custom monitoring level` |
| **listenerProps**                                                                                                                                                             |
| `listenerProps.MAX.RECOVERY.RETRIES`    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Message listener service` → `Custom properties` |
| `listenerProps.RECOVERY.RETRY.INTERVAL` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Message listener service` → `Custom properties` |
| **logging**                                                                                                                                                          |
| `logging.accessMaximumSize`        | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Logging and tracing` → `General Properties` |
| `logging.accessMaximumBackupFiles` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Logging and tracing` → `General Properties` |
| `logging.errorMaximumSize`         | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Logging and tracing` → `General Properties` |
| `logging.errorMaximumBackupFiles`  | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Logging and tracing` → `General Properties` |
| **jvmCustomPropForChain**                                                                                                                                                                                                                                                                 |
| `jvmCustomPropForChain.propValue` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Web Container Settings` → `Web container transport chains` → `WCInboundDefault` → `HTTP inbound channel (HTTP_2)` → `Custom properties` → `EnableBuildBackupList` |

## WAS_FPI_UTIL_ADMIN_ROLE

| Настройка conf                   | Настройка на WAS                                          |
| -------------------------------- | --------------------------------------------------------- |
| **Administrative user roles**                                                                |
| `admin_role.cluster`             | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.object.removeRoles`  | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.object.adminRoles`   | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.object.monitorRoles` | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.admin.users`         | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.admin.groups`        | `WAS` → `Users and Groups` → `Administrative group roles` |
| `admin_role.admin.roles`         | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.monitor.users`       | `WAS` → `Users and Groups` → `Administrative user roles`  |
| `admin_role.monitor.groups`      | `WAS` → `Users and Groups` → `Administrative group roles` |
| `admin_role.monitor.roles`       | `WAS` → `Users and Groups` → `Administrative user roles`  |

## WAS_FPI_UTIL_COPY_FILES

| Настройка conf      | Настройка на WAS                                              |
| ------------------- | ------------------------------------------------------------- |
| **copyFile**                                                                        |
| `copyFile.1.srcDir` | `WAS` → `JDBC` → `JDBC providers` → `Oracle JDBC Driver (XA)` |
| `copyFile.1.dstDir` | `/usr/IBM/AppServer_EFS/lib/ext/ojdbc7.jar`                   |

## WAS_FPI_UTIL_DEL_RES

| Настройка conf                            | Настройка на WAS                                                                |
| ------------------------------------------| ------------------------------------------------------------------------------- |
| **del_res**                                                                                                                 |
| `del_res.object.delete_dataSource`        | `WAS` → `Resources` → `JDBC` → `Data sources`                                   |
| `del_res.object.delete_connectionFactory` | `WAS` → `Resources` → `JMS` → `Connection factories`                            |
| `del_res.object.delete_queue`             | `WAS` → `Resources` → `JMS` → `Queues`                                          |
| `del_res.object.delete_activationSpec`    | `WAS` → `Resources` → `JMS` → `Activation specifications`                       |
| `del_res.object.delete_workManager`       | `WAS` → `Resources` → `Concurrency` → `Work managers`                           |
| `del_res.object.delete_timerManager`      | `WAS` → `Resources` → `Concurrency` → `Timer managers (Deprecated)`             |
| `del_res.object.delete_nameSpaceBinding`  | `WAS` → `Environment` → `Naming` → `Name Space Bindings`                        |
| `del_res.object.delete_jaas`              | `WAS` → `JDBC` → `Data sources` → `jdbcName` → `JAAS - J2C authentication data` |
| `del_res.object.delete_app`               | `WAS` → `Applications` → `WebSphere enterprise applications`                    |

## WAS_FPI_UTIL_LDAP2

| Настройка conf                  | Настройка на WAS                                                                                                                |
| ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| **Global security/Federated Repositories**                                                                                                                        |
| `ldap2.sudir.bindPassword`      | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.adminUser`               | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.ldapServerType`    | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.host`              | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.port`              | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.bindDN`            | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.baseEntryBindName` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.groupSearchBases`  | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.backupNeeded`      | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.backupHost`        | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| `ldap2.sudir.backupPort`        | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Federated Repositories` |
| **Administrative user roles**                                                                                                                                          |
| `admin_role.cluster`             | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.object.removeRoles`  | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.object.adminRoles`   | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.object.monitorRoles` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.admin.users`         | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.admin.groups`        | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative group roles` |
| `admin_role.admin.roles`         | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.monitor.users`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |
| `admin_role.monitor.groups`      | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative group roles` |
| `admin_role.monitor.roles`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `Administrative user roles`  |

## WAS_FPI_UTIL_LTPA_*

| Настройка conf            | Настройка на WAS                                |
| ------------------------- | ----------------------------------------------- |
| **ltpa**                                                                    |
| `ltpa.export.ltpaKeyFile` | `WAS` → `Security` → `Global security` → `LTPA` |
| `ltpa.import.ltpaKeyFile` | `WAS` → `Security` → `Global security` → `LTPA` |

## WAS_FPI_UTIL_MODIFY_WMQCF

| Настройка conf                                     | Настройка на WAS                                                                  |
| -------------------------------------------------- | --------------------------------------------------------------------------------- |
| **wmqcf**                                                                                                                              |
| `modify_wmqcf.cluster`                             | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` |
| `modify_wmqcf.object.modify_WMQCF`                 | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` |
| `modify_wmqcf.object.modify_WMQCFConnections`      | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` |
| `modify_wmqcf.object.modify_WMQCFSupport2Phase`    | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` |
| `modify_wmqcf.object.modifyResourceAdapter`        | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` |
| `modify_wmqcf.object.modifyQueueEnc`               | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` |
| `modify_wmqcf.jndiNameList`                        | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` |
| `modify_wmqcf.connectionTimeout`                   | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.maxConnections`                      | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.minConnections`                      | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.reapTime`                            | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.unusedTimeout`                       | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.agedTimeout`                         | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.purgePolicy`                         | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Connection pool` |
| `modify_wmqcf.numberOfSharedPoolPartitions`        | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.numberOfFreePoolPartitions`          | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.freePoolDistributionTableSize`       | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.surgeThreshold`                      | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.surgeCreationInterval`               | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.stuckTimerTime`                      | `WAS` → `Resources` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties`         |
| `modify_wmqcf.stuckTime`                           | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.stuckThreshold`                      | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Connection factories` → `built-in-jms-connectionfactory` → `Connection pools` → `Advanced connection pool properties` |
| `modify_wmqcf.sess.connectionTimeout`              | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.sess.maxConnections`                 | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.sess.minConnections`                 | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.sess.reapTime`                       | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.sess.unusedTimeout`                  | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.sess.agedTimeout`                    | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.sess.purgePolicy`                    | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` → `Session pool` |
| `modify_wmqcf.qmgrName`                            | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` |
| `modify_wmqcf.qmgrHostname`                        | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` |
| `modify_wmqcf.qmgrPortNumber`                      | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` |
| `modify_wmqcf.qmgrSvrconnChannel`                  | `WAS` → `Resources` → `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queue connection factories` → `audit` |
| `modify_wmqcf.resourceAdapter.reconnRetryCount`    | `WAS` → `Resources` → `Resource adapters` → `Resource adapte` |
| `modify_wmqcf.resourceAdapter.reconnRetryInterval` | `WAS` → `Resources` → `Resource adapters` → `Resource adapte` |
| `modify_wmqcf.modifyQueueEnc.jndiNameList`         | Resources→ `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queues` → `auditInQueue` |
| `modify_wmqcf.modifyQueueEnc.ccsid`                | Resources→ `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queues` → `auditInQueue` → `Advanced properties` |
| `modify_wmqcf.modifyQueueEnc.useNativeEncoding`    | Resources→ `JMS` → `JMS providers` → `WebSphere MQ messaging provider` → `Queues` → `auditInQueue` → `Advanced properties` |

## WAS_FPI_UTIL_SSL

| Настройка conf                    | Настройка на WAS                                                                          |
| --------------------------------- | ----------------------------------------------------------------------------------------- |
| **ssl**                                                                                                                       |
| `ssl.copy.keyStore.needed`        | `WAS` → `Security` → `SSL certificate and key management` → `Key stores and certificates` |
| `ssl.block.keyStore`              | `WAS` → `Security` → `SSL certificate and key management` → `Key stores and certificates` |
| `ssl.copy.keyStore.list`          | `WAS` → `Security` → `SSL certificate and key management` → `Key stores and certificates` |
| `ssl.copy.1.keyStoreName`         | `WAS` → `Security` → `SSL certificate and key management` → `Key stores and certificates` |
| `ssl.copy.sslConfig.needed`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` |
| `ssl.copy.config.list`            | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` |
| `ssl.copy.1.config.name`          | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` |
| `ssl.copy.1.config.keyStoreName`  | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` |
| `ssl.copy.1.servCertAlias`        | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` → `Signer certificates` |
| `ssl.copy.1.clientCertAlias`      | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` → `Signer certificates` |
| `ssl.copy.1.enabledCiphers`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` → `Signer certificates` |
| `ssl.copy.1.sslProtocol`          | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` → `Quality of protection (QoP) settings` |
| `ssl.copy.1.clientAuthentication` | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultSSLSettings` → `Quality of protection (QoP) settings` |
| `ssl.copy.1.trustStoreName`       | `WAS` → `Servers` → `Server Types` → `WebSphere application servers` → `server1` → `Security domain` → `RMI/IIOP security` → `CSIv2 inbound communications` → `SSL configurations` → `Key stores and certificates` → `NodeDefaultTrustStore` |

## WAS_MANAGE_SDK

| Настройка conf    | Настройка на WAS                                        |
| ----------------- | ------------------------------------------------------- |
| **Java SDKs**                                                               |
| `was_sdk_version` | `WAS` → `Application servers` → `server1` → `Java SDKs` |
