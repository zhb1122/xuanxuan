# 璇璇

自建的远程桌面客户端与 UDP 打洞协调服务。只需一台有公网 IP 的 Linux 服务器即可部署自己的协调服务，两端通过 UDP 打洞后直接建立 QUIC + TLS 1.3 端到端加密连接。

## 部署协调服务器

在仓库目录下以 root 运行：

```bash
sudo bash server/install.sh --host <你的公网IP或域名>
```

- 默认监听 `21118/tcp`（HTTPS）与 `3478/udp`（STUN），可用 `--port`、`--stun-port` 修改
- 安装完成后在 `/etc/ddremote-server/client.json` 生成客户端配置

## 编译客户端

需要 Rust 1.89+、C/C++ 编译工具链与 Python 3.9+：

```bash
cargo build --release --workspace
```

产物位于 `target/release/`：
- `rc-gui`：桌面图形主界面
- `rc-host`：被控端屏幕共享服务（`rc-host --cloud`）
- `rc-viewer`：控制端远程窗口
- `rc-daemon`：本地后台守护进程

## 配置客户端

把服务器生成的 `/etc/ddremote-server/client.json` 保存到：

| 系统 | 配置文件路径 |
|---|---|
| macOS / Linux | `~/.remotecraft/cloud.json` |
| Windows | `%USERPROFILE%\.remotecraft\cloud.json` |

或在客户端「系统设置」中粘贴配置串。

## 安全说明

- 连接码采用随机盐 `scrypt` 哈希存储；单台设备每 3 小时最多允许输错 20 次连接码
- 控制端首次连接时绑定被控端证书指纹（TOFU），后续证书变化会拦截并告警
- 端到端加密：画面与键鼠数据不经过协调服务器转发

## 许可证

[GNU Affero General Public License v3.0](LICENSE)

## 发布更新（客户端自动检查更新）

客户端启动时会查询 GitHub 仓库最新 Release（`zhb1122/xuanxuan`），发现新版本时会在界面顶部和「关于」页提示，一键下载安装包并静默覆盖升级。

发布新版本步骤：
1. 修改 `Cargo.toml` 中 `[workspace.package] version`（例如 `0.1.1`）
2. `cargo build --release --workspace`
3. 用 Inno Setup 编译 `installer/XuanXuan.iss`，生成 `installer/out/XuanXuan-Setup.exe`
4. `gh release create v0.1.1 installer/out/XuanXuan-Setup.exe --title v0.1.1 --notes "更新说明"`
