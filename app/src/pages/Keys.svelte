<script lang="ts">
  import { app, save } from "../lib/store.svelte";
  import { call, holdName } from "../lib/api";

  const s = $derived(app.s!);
  const mac = $derived(app.info!.platform === "mac");
  const hold = $derived(holdName(s, app.info!.holdKeys));
  const prefix = (m: number) =>
    (mac ? [[1, "⌃"], [2, "⌥"], [4, "⇧"], [8, "⌘"]] : [[1, "Ctrl+"], [2, "Alt+"], [4, "Shift+"], [8, "Win+"]])
      .filter(([b]) => m & (b as number)).map(([, n]) => n).join("");
  const tap = $derived(s.tapShortcut ? prefix(s.tapShortcut.mods) + s.tapShortcut.name : "未设置");
  const paste = $derived(s.pasteShortcut ? prefix(s.pasteShortcut.mods) + s.pasteShortcut.name : "未设置");

  type Target = "tap" | "hold" | "paste";
  let target = $state<Target>("tap");
  const rec = (t: Target) => app.recording && target === t;

  function record(t: Target) {
    const on = !rec(t);
    target = t;
    app.recording = on;
    call("record_shortcut", { on, hold: t === "hold", paste: t === "paste" });
  }
</script>

<h2>快捷键</h2>
<div class="sub">两种方式可同时使用；同一个修饰键也可以既长按又点按。</div>
<div class="keys">
  <div class="kcard">
    <div class="art"><span class="kbd press">{hold}</span><span class="hint">按住说话 · 松开结束</span></div>
    <h4>长按说话</h4>
    <small>适合短句，松手即识别完成</small>
    <select class="sel" value={s.holdKey} onchange={(e) => save({ holdKey: e.currentTarget.value })}>
      {#each app.info!.holdKeys as k}<option value={k.id}>{k.name}</option>{/each}
      {#if s.holdCombo}<option value="custom">{s.holdCombo.name}</option>{/if}
    </select>
    <button class="rec hold" class:active={rec("hold")} onclick={() => record("hold")}>
      {#if rec("hold")}按住组合键再松开…（Esc 取消）{:else}自定义组合键，如 {mac ? "⌃ + ⌥" : "Ctrl + Alt"} 或 修饰键 + 空格{/if}
    </button>
  </div>
  <div class="kcard">
    <div class="art"><span class="kbd tap">{tap}</span><span class="hint">点一下开始 · {s.silenceStop ? "停顿自动结束" : "再点一下结束"}</span></div>
    <h4>点按说话</h4>
    <small>适合长段口述，再点一次可提前结束</small>
    <div class="recrow">
      <button class="rec" class:active={rec("tap")} onclick={() => record("tap")}>
        {#if rec("tap")}请按下快捷键…（Esc 取消）{:else}<span class="kbd mini">{tap}</span>点击后按下新的快捷键{/if}
      </button>
      {#if s.tapShortcut && !rec("tap")}<button class="clear" title="关闭点按快捷键" onclick={() => save({ tapShortcut: null })}>✕</button>{/if}
    </div>
  </div>
</div>
<!-- 中键说话同样按静音自动结束：只开中键、关掉点按快捷键时也要能调 -->
{#if s.tapShortcut || s.middleClick}
  <h3>{s.tapShortcut ? "点按模式" : "中键模式"}</h3>
  <div class="group">
    <div class="row">
      <div class="lbl">静音自动结束<small>{s.silenceStop ? "停顿超过该时长视为说完；快到时浮窗底边有一条细线在缩短" : "已关闭，需再点一次结束"}</small></div>
      {#if s.silenceStop}
        <input type="range" min="1" max="15" step="0.5" value={s.silence} oninput={(e) => save({ silence: +e.currentTarget.value })} />
        <b class="val">{s.silence} 秒</b>
      {/if}
      <button class="sw" class:on={s.silenceStop} onclick={() => save({ silenceStop: !s.silenceStop })} aria-label="静音自动结束"></button>
    </div>
  </div>
{/if}
<h3>鼠标</h3>
<div class="group">
  <div class="row">
    <div class="lbl">中键说话<small>点一下开始，再点一下结束。结果留在候选框：先点要输入的位置，再点候选；右键候选框取消。开启后其他程序收不到中键</small></div>
    <button class="sw" class:on={s.middleClick} onclick={() => save({ middleClick: !s.middleClick })} aria-label="中键说话"></button>
  </div>
</div>
<h3>再次粘贴</h3>
<div class="group">
  <div class="row">
    <div class="lbl">粘贴最近一条识别结果<small>{s.history ? "忘了粘贴或想再贴一次时用；托盘菜单里也能复制最近几条" : "需要先在「历史」页开启识别历史"}</small></div>
    <div class="recrow paste">
      <button class="rec" class:active={rec("paste")} onclick={() => record("paste")}>
        {#if rec("paste")}请按下 修饰键+键…（Esc 取消）{:else}<span class="kbd mini">{paste}</span>点击后按下新的快捷键{/if}
      </button>
      {#if s.pasteShortcut && !rec("paste")}<button class="clear" title="关闭粘贴快捷键" onclick={() => save({ pasteShortcut: null })}>✕</button>{/if}
    </div>
  </div>
</div>

<style>
  .keys { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
  .kcard { background: var(--card); border: 1px solid var(--line); border-radius: var(--r); padding: 16px; }
  .art { height: 86px; border-radius: var(--rs); background: var(--card2); display: flex; align-items: center; justify-content: center; gap: 10px; margin-bottom: 12px; }
  .hint { color: var(--fg3); }
  .kbd { min-width: 44px; height: 36px; padding: 0 10px; border-radius: 7px; background: var(--card); border: 1px solid var(--line); border-bottom-width: 3px; display: grid; place-items: center; font-weight: 600; font-size: 13px; white-space: nowrap; }
  .kbd.mini { height: 24px; min-width: 0; font-size: 12px; border-bottom-width: 2px; }
  .kbd.press { animation: press 2.4s infinite; }
  .kbd.tap { animation: tap 2.4s infinite; }
  @keyframes press { 0%, 10% { transform: none; border-bottom-width: 3px; } 15%, 70% { transform: translateY(2px); border-bottom-width: 1px; background: color-mix(in srgb, var(--accent) 18%, var(--card)); } 75%, 100% { transform: none; border-bottom-width: 3px; } }
  @keyframes tap { 0%, 8% { transform: none; } 10%, 16% { transform: translateY(2px); background: color-mix(in srgb, var(--accent) 18%, var(--card)); } 18%, 100% { transform: none; } }
  h4 { font-size: 14px; margin-bottom: 2px; }
  .kcard small { color: var(--fg2); font-size: 12px; display: block; margin-bottom: 12px; }
  .recrow { display: flex; gap: 6px; align-items: center; }
  .rec { flex: 1; display: flex; align-items: center; gap: 6px; border: 1.5px dashed var(--accent); border-radius: var(--rs); padding: 6px 10px; color: var(--fg2); cursor: pointer; background: none; text-align: left; }
  .rec.active { background: color-mix(in srgb, var(--accent) 10%, transparent); color: var(--accent); }
  .rec.hold { width: 100%; margin-top: 8px; font-size: 12px; }
  .recrow.paste { width: 280px; }
  .clear { border: 0; background: none; color: var(--fg3); cursor: pointer; font-size: 13px; padding: 4px; }
  input[type="range"] { accent-color: var(--accent); width: 180px; }
  .val { width: 56px; }
</style>
