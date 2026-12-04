# ferry-remote 弱网实验：UDP、仅 SSH 与 mosh 对比

2026-12-04，ferry-remote 0.5.7（提交 `0eff41cc`），mosh 1.4.0。

ferry-remote 是 Ferry 连接远程主机用的程序：会话常驻在远程主机上，客户端先通过 SSH 接入，然后切到加密的 UDP 通道；UDP 不通时留在 SSH 上。这次实验在同样的模拟弱网下，比较四种客户端：

| 客户端 | 说明 |
|---|---|
| **ferry-remote（UDP）** | 默认方式：SSH 接入后切到 UDP |
| **ferry-remote（仅 SSH）** | `--no-udp`，始终走 SSH（TCP）。UDP 被防火墙挡住时就是这种情况 |
| **mosh** | mosh 1.4.0，默认的自适应预测回显 |
| **mosh（关闭预测）** | `--predict=never`，只在按键回显测试里作参照 |

## 结论

- **打字手感：弱网下和 mosh 相同，局域网更快。** 弱 4G 和差 Wi-Fi 下，两者按键回显的中位数都不到 1 ms（预测回显，键入的字符先画在本地）。局域网里 ferry-remote 1.3 ms、mosh 10.5 ms：mosh 按帧刷新，至少要等一帧。
- **真实往返：UDP 版最快。** 必须等服务端回答的往返（T2），ferry-remote（UDP）在三种网络下都是最低的：局域网 1.8 ms 对 mosh 11 ms，弱 4G 305 ms 对 317 ms，差 Wi-Fi 108 ms 对 120 ms，差异都显著。尾部延迟（p90）也更低。
- **换网络：UDP 版比 mosh 快一个数量级。** 客户端 IP 变化后（T4），ferry-remote（UDP）0.1–0.4 秒恢复，mosh 在弱网下要 3 秒左右。
- **断网恢复：短断网和 mosh 一样，弱网下 30 秒以上的断网慢约 1 秒。** 断 5 秒后两者都在 0.1–0.3 秒恢复；弱网下断 30 秒、120 秒后，ferry-remote（UDP）要 0.9–1.8 秒，mosh 0.2–0.7 秒。这是下一步要改进的地方（见文末）。
- **只有 ferry-remote 能做到的：** 客户端被杀掉后会话还在、能重新接上（T7：ferry-remote 9/9，mosh 0/9）；5000 行输出完整保留在终端里（T8：ferry-remote 5000/5000，mosh 只剩最后一屏 28 行）。断网期间敲的键，恢复后都只到达一次。
- **仅 SSH 明显更差，但能用。** 打字手感一样（同样有预测回显），但断网后要 0.7–11 秒恢复，换网络要 10–15 秒（要等 TCP 连接超时再重连），大量输出时 Ctrl-C 要 1.1–1.4 秒才停。所以默认走 UDP，SSH 只作为 UDP 被挡时的后备。
- **流量更省。** 空闲 60 秒 ferry-remote（UDP）约 4 KiB，mosh 约 7 KiB；打 100 个字符 28–46 KiB，mosh 44–53 KiB。

## 实验方法

全部在一台 Linux 机器上完成，不需要 root：`script/weaknet_bench/run` 在无特权的用户 + 网络命名空间里，为每个测试任务建一对网络命名空间（客户端、服务端），用 veth 相连，两个方向都用 `tc netem` 整形；每个任务有自己的 sshd 和远程 HOME，所以可以并行跑。客户端运行在伪终端里，用 [pyte](https://github.com/selectel/pyte) 解析屏幕内容来判断“看见了没有”。远端运行的是一个小探针程序（`probe.py`），根据测试打印回显、计数、时间戳或大量输出。

三种网络（netem 参数作用于每个方向）：

| 代号 | 模拟 | 往返延迟 | 丢包 | 带宽 |
|---|---|---|---|---|
| P0 | 局域网 | 1 ms | 无 | 不限 |
| P3 | 弱 4G | 300 ms ± 50 ms 抖动 | 每个方向 2% | 1 Mbit/s |
| P4 | 差 Wi-Fi | 100 ms ± 30 ms 抖动 | 突发丢包约 11%（Gilbert 模型，平均一次丢 2.5 个包） | 5 Mbit/s |

测试项：

| 代号 | 测什么 | 每组次数 |
|---|---|---|
| T0 | 从启动客户端到出现 shell 提示符 | 10 |
| T1 | 在类似编辑器的程序里打字：回显出现的时间（预测回显也算），以及被服务端确认的时间 | 150 |
| T2 | 不可预测的往返：发一个键，等服务端打印的回答 | 150 |
| T3 | 断网 5 / 30 / 120 秒后多久恢复；断网期间敲的 5 个键是否恰好到达一次 | 各 8 |
| T4 | 客户端换 IP（模拟换网络）后多久恢复 | 8 |
| T5 | 大量输出时按 Ctrl-C，到看见程序停下 | 5 |
| T6 | 空闲 60 秒、打 100 个字符的线路流量（双向） | 3 |
| T7 | 杀掉客户端后，会话是否还在、能否接回 | 3 |
| T8 | 一次输出 5000 行，客户端终端里最后留下几行 | 3 |

所有任务并行运行。为了确认并行没有影响延迟，最后单独再跑一次局域网下的 T2 作校准：ferry-remote（UDP）单独 1.80 ms、并行 1.82 ms，仅 SSH 1.82 / 1.87 ms，mosh 10.93 / 11.06 ms，几乎没有差别。

下面的图里，柱子是中位数，须线是第 10 到第 90 百分位；很多图用对数纵轴。

## 结果

### 打字：按键回显（T1）

![按键回显](images/weaknet/t1-key-echo.png)

左图是字符出现在屏幕上的时间。ferry-remote 和 mosh 都有预测回显：往返超过 30 ms 时，键入的字符先在本地画出来（带下划线），服务端确认后再去掉下划线，所以弱网下中位数都不到 1 ms。关掉预测的 mosh（灰色）要等完整的往返，弱 4G 下 322 ms。局域网里 ferry-remote 1.3 ms，mosh 10.5 ms：局域网往返太短不需要预测，ferry-remote 收到就转给终端，mosh 则要等下一帧。

右图是服务端确认的时间，也就是真正的往返。差 Wi-Fi 下 ferry-remote（UDP）中位数 105 ms，比 mosh 的 122 ms 低，p90 也低（155 ms 对 226 ms）。

![按键回显分布](images/weaknet/t1-key-echo-cdf.png)

回显延迟的累计分布。三条有预测的曲线几乎重合；约 4% 的按键（每个 RTT 窗口内的第一个键、以及丢包后）需要等真实往返，所以曲线在右端有一段尾巴。

### 往返与连接（T2、T0）

![往返与连接](images/weaknet/t0-t2-connect-rtt.png)

T2 的按键回答无法预测，测的是纯粹的往返。ferry-remote（UDP）在三种网络下中位数都最低；仅 SSH 在弱网下尾部明显更长（差 Wi-Fi p90 547 ms，UDP 145 ms），因为 TCP 丢包后要等重传，后面的数据也被堵住。

建立连接（T0）：局域网 ferry-remote 0.21 秒、mosh 0.33 秒；弱网下都是 2–5 秒，主要花在 SSH 握手上，差异不显著。

### 断网恢复（T3）

![断网恢复](images/weaknet/t3-outage-recovery.png)

断网 5 秒：ferry-remote（UDP）和 mosh 几乎一样（0.1–0.3 秒）。断网 30 秒和 120 秒：局域网下 ferry-remote（UDP）0.1–0.4 秒、mosh 0.1 秒；弱网下 ferry-remote（UDP）0.9–1.8 秒，mosh 0.2–0.7 秒。仅 SSH 要 0.7–11 秒，波动也大：TCP 连接在断网期间失效，要发现后再重新建立 SSH 连接。

断网期间敲的键：三种客户端在所有组合下都恰好到达一次（见下文“关于 T3 按键检查”）。

### 换网络与 Ctrl-C（T4、T5）

![换网络与 Ctrl-C](images/weaknet/t4-t5-roaming-interrupt.png)

换 IP（T4）：ferry-remote（UDP）的包带序号和加密校验，服务端认最新一个合法包的来源地址，客户端每 100 ms 检查一次出口地址、变了立刻换 socket 发包，所以 0.1–0.4 秒就恢复；mosh 弱网下要 3 秒左右。仅 SSH 要 10–15 秒：TCP 连接绑定在旧地址上，要等 SSH 的保活超时（3 秒 × 3 次）才会重连。

Ctrl-C（T5）：大量输出时按 Ctrl-C，ferry-remote（UDP）会跳过积压、只发最新约 2 KB，所以和 mosh 一样在一个往返左右停下；仅 SSH 时已经在 TCP 管道里的数据只能等它传完，要 1.1–1.4 秒。

### 流量（T6）

![流量](images/weaknet/t6-bandwidth.png)

ferry-remote（UDP）包头只有 10 字节、空闲时心跳更少，流量比 mosh 省；仅 SSH 的空闲流量最高（SSH 的保活加 TCP 确认）。

### 会话保留与输出完整性（T7、T8）

| | ferry-remote（UDP） | ferry-remote（仅 SSH） | mosh |
|---|---|---|---|
| 杀掉客户端后接回原会话（T7） | 9/9 | 9/9 | 0/9 |
| 5000 行输出最后留在终端里的行数（T8） | 5000 | 5000 | 28 |

mosh 只同步“当前屏幕”，中间滚过去的输出不会到达客户端，客户端退出后会话也随之结束；ferry-remote 的会话由远程的守护进程持有，按字节偏移续传，所有输出都会到达，客户端断开、崩溃、换电脑都能接回。

## 关于 T3 按键检查

第一次完整运行里，局域网断网 120 秒的组合中，ferry-remote（UDP）有 2/8 次被判为“断网期间的按键没有恰好到达一次”，但这两次收到的按键数量都是对的。原因在测试本身：探针把“收到几个键”和“最后收到的键”打印在同一行，ferry-remote 恢复后会把 120 秒积压的输出一口气补上（每 0.1 秒一行时钟），测试程序可能正好读到这一行只重画了一半。mosh 每次只画完整的一帧，不会出现这种情况。

测试改为等这一行稳定（最多 5 秒）后再判断；如果按键真的乱序或丢失，这一行永远不会对上，仍然会判失败。用修正后的测试重跑这一组合（三种客户端各 8 次），三种客户端都是 8/8。重跑结果取代了第一次运行里这一组合的数据，上面的图和数字用的都是重跑结果：恢复时间 ferry-remote（UDP）0.44 秒、仅 SSH 0.66 秒、mosh 0.09 秒（第一次运行分别是 0.89、7.5、0.10 秒，仅 SSH 的波动很大）。

## 下一步

- **30 秒以上的断网恢复慢约 1 秒。** 推测是 UDP 静默超过 15 秒后客户端开始尝试重新走 SSH，网络恢复时要等这次 SSH 尝试结束。可以让 UDP 包一到就放弃进行中的 SSH 重连。
- **仅 SSH 时换网络要 10–15 秒。** 可以像 UDP 那样监视出口地址，地址一变就立刻重连，而不是等 SSH 保活超时。

## 复现

```sh
# 需要 mosh、sshd、iproute2，以及带 pyte、numpy、scipy 的 Python（画图还要 matplotlib）
WEAKNET_PYTHON=<python> script/weaknet_bench/run --plan reduced      # 约 50 分钟，报告在 .tmp/weaknet-bench/
<python> script/weaknet_bench/plot.py .tmp/weaknet-bench/<运行目录> docs/images/weaknet
<python> script/weaknet_bench/plot_readme.py .tmp/weaknet-bench/<运行目录> docs/images/weaknet   # README 里的汇总图
```

`--plan smoke` 每项跑一两次检查环境；`--plan retry` 配合 `WEAKNET_TESTS`、`WEAKNET_GROUPS`、`WEAKNET_PROFILE`、`WEAKNET_OUTAGE`、`WEAKNET_N` 重跑单项。逐项的数字（中位数及 95% 置信区间、p90、p99、Mann-Whitney 检验）在每次运行的 `report.md` 里；这次实验的完整数字见 [ferry-remote-weaknet-data.md](ferry-remote-weaknet-data.md)。
