<script lang="ts">
  // N-830：shadcn-svelte `ui/*` 底座展示（仅 Gallery 用，浅/深跟随系统）。新页面/换芯包（N-832/N-833）从这里对照取用法。
  import Bell from '@lucide/svelte/icons/bell';
  import Inbox from '@lucide/svelte/icons/inbox';
  import Info from '@lucide/svelte/icons/info';
  import { Button } from '$lib/components/ui/button/index.js';
  import * as Card from '$lib/components/ui/card/index.js';
  import { Input } from '$lib/components/ui/input/index.js';
  import { Textarea } from '$lib/components/ui/textarea/index.js';
  import { Label } from '$lib/components/ui/label/index.js';
  import SelectField from '$lib/components/SelectField.svelte';
  import { Checkbox } from '$lib/components/ui/checkbox/index.js';
  import { RadioGroup, RadioGroupItem } from '$lib/components/ui/radio-group/index.js';
  import { Switch } from '$lib/components/ui/switch/index.js';
  import * as Tabs from '$lib/components/ui/tabs/index.js';
  import { ToggleGroup, ToggleGroupItem } from '$lib/components/ui/toggle-group/index.js';
  import { Slider } from '$lib/components/ui/slider/index.js';
  import * as Alert from '$lib/components/ui/alert/index.js';
  import * as AlertDialog from '$lib/components/ui/alert-dialog/index.js';
  import * as Dialog from '$lib/components/ui/dialog/index.js';
  import * as Sheet from '$lib/components/ui/sheet/index.js';
  import * as Tooltip from '$lib/components/ui/tooltip/index.js';
  import * as Popover from '$lib/components/ui/popover/index.js';
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu/index.js';
  import { Badge } from '$lib/components/ui/badge/index.js';
  import { Separator } from '$lib/components/ui/separator/index.js';
  import * as Table from '$lib/components/ui/table/index.js';
  import { Progress } from '$lib/components/ui/progress/index.js';
  import { Kbd, KbdGroup } from '$lib/components/ui/kbd/index.js';
  import * as Empty from '$lib/components/ui/empty/index.js';
  import * as Field from '$lib/components/ui/field/index.js';
  import { Spinner } from '$lib/components/ui/spinner/index.js';
  import { ScrollArea } from '$lib/components/ui/scroll-area/index.js';
  import * as Collapsible from '$lib/components/ui/collapsible/index.js';

  let sw = $state(true);
  let chk = $state(true);
  let radio = $state('a');
  let tg = $state('one');
  let slider = $state(60);
  let sel = $state('zh');
  let prog = $state(45);
  let fold = $state(true);
  const langs = [
    { value: 'zh', label: '中文' },
    { value: 'en', label: 'English' },
    { value: 'ja', label: '日本語' },
  ];
</script>

<section class="grid gap-4" aria-label="shadcn-svelte ui 底座" data-testid="gallery-ui-kit">
  <h2 class="text-title">ui/* 底座（shadcn-svelte，N-830）</h2>
  <p class="m-0 text-small" style="color: var(--ink-2)">
    浅/深跟随系统。主色 = --accent；控件边界 = --line-strong；焦点环 = 主色。尚未接入任何页面。
  </p>

  <Tooltip.Provider>
    <div class="grid gap-4" style="grid-template-columns: 1fr 1fr">
      <Card.Root>
        <Card.Header>
          <Card.Title>按钮 / 徽标 / 键帽</Card.Title>
          <Card.Description>变体与状态一览</Card.Description>
        </Card.Header>
        <Card.Content class="grid gap-3">
          <div class="flex flex-wrap items-center gap-2">
            <Button>主要</Button>
            <Button variant="secondary">次要</Button>
            <Button variant="outline">描边</Button>
            <Button variant="ghost">幽灵</Button>
            <Button variant="destructive">危险</Button>
            <Button variant="link">链接</Button>
            <Button disabled>禁用</Button>
            <Button size="icon" variant="outline" aria-label="提醒"><Bell /></Button>
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <Badge>默认</Badge>
            <Badge variant="secondary">次要</Badge>
            <Badge variant="outline">描边</Badge>
            <Badge variant="destructive">错误</Badge>
            <KbdGroup><Kbd>⌃</Kbd><Kbd>⌥</Kbd><Kbd>S</Kbd></KbdGroup>
            <Spinner />
          </div>
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header>
          <Card.Title>输入类</Card.Title>
          <Card.Description>Input / Textarea / 下拉（全应用统一用 SelectField）</Card.Description>
        </Card.Header>
        <Card.Content class="grid gap-3">
          <div class="grid gap-1.5"><Label for="g-in">名称</Label><Input id="g-in" placeholder="占位文字" value="示例" /></div>
          <div class="grid gap-1.5"><Label for="g-in2">错误态</Label><Input id="g-in2" aria-invalid="true" value="不合法" /></div>
          <div class="grid gap-1.5"><Label for="g-ta">备注</Label><Textarea id="g-ta" placeholder="多行输入" /></div>
          <div class="flex flex-wrap items-center gap-3">
            <SelectField bind:value={sel} aria-label="下拉" options={langs} />
          </div>
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header><Card.Title>选择类</Card.Title></Card.Header>
        <Card.Content class="grid gap-3">
          <div class="flex items-center gap-2"><Switch bind:checked={sw} id="g-sw" /><Label for="g-sw">开关</Label></div>
          <div class="flex items-center gap-2"><Checkbox bind:checked={chk} id="g-ck" /><Label for="g-ck">复选框</Label></div>
          <RadioGroup bind:value={radio}>
            <div class="flex items-center gap-2"><RadioGroupItem value="a" id="g-r1" /><Label for="g-r1">选项 A</Label></div>
            <div class="flex items-center gap-2"><RadioGroupItem value="b" id="g-r2" /><Label for="g-r2">选项 B</Label></div>
          </RadioGroup>
          <ToggleGroup type="single" bind:value={tg} variant="outline">
            <ToggleGroupItem value="one">原文+译文</ToggleGroupItem>
            <ToggleGroupItem value="two">仅译文</ToggleGroupItem>
            <ToggleGroupItem value="three">仅原文</ToggleGroupItem>
          </ToggleGroup>
          <Slider type="single" bind:value={slider} max={100} step={1} aria-label="滑块" />
          <Progress value={prog} max={100} aria-label="进度" />
          <input class="sr-only" type="range" min="0" max="100" bind:value={prog} aria-label="调整进度示例" />
        </Card.Content>
      </Card.Root>

      <Card.Root>
        <Card.Header><Card.Title>标签页 / 提示 / 折叠 / 分隔</Card.Title></Card.Header>
        <Card.Content class="grid gap-3">
          <Tabs.Root value="a">
            <Tabs.List>
              <Tabs.Trigger value="a">翻译</Tabs.Trigger>
              <Tabs.Trigger value="b">发言</Tabs.Trigger>
              <Tabs.Trigger value="c" disabled>声音</Tabs.Trigger>
            </Tabs.List>
            <Tabs.Content value="a"><p class="m-0 p-2 text-small">面板 A</p></Tabs.Content>
            <Tabs.Content value="b"><p class="m-0 p-2 text-small">面板 B</p></Tabs.Content>
          </Tabs.Root>
          <Separator />
          <div class="flex items-center gap-3">
            <Tooltip.Root>
              <Tooltip.Trigger>
                {#snippet child({ props })}<Button variant="outline" size="icon" aria-label="说明" {...props}><Info /></Button>{/snippet}
              </Tooltip.Trigger>
              <Tooltip.Content>一句话说明（HelpTip 的底座）</Tooltip.Content>
            </Tooltip.Root>
            <Popover.Root>
              <Popover.Trigger>{#snippet child({ props })}<Button variant="outline" {...props}>弹层</Button>{/snippet}</Popover.Trigger>
              <Popover.Content class="w-56"><Popover.Header><Popover.Title>弹层标题</Popover.Title><Popover.Description>弹层内容</Popover.Description></Popover.Header></Popover.Content>
            </Popover.Root>
            <DropdownMenu.Root>
              <DropdownMenu.Trigger>{#snippet child({ props })}<Button variant="outline" {...props}>菜单</Button>{/snippet}</DropdownMenu.Trigger>
              <DropdownMenu.Content>
                <DropdownMenu.Item>复制摘要</DropdownMenu.Item>
                <DropdownMenu.Item>导出</DropdownMenu.Item>
                <DropdownMenu.Separator />
                <DropdownMenu.Item variant="destructive">删除</DropdownMenu.Item>
              </DropdownMenu.Content>
            </DropdownMenu.Root>
          </div>
          <Collapsible.Root bind:open={fold}>
            <Collapsible.Trigger>{#snippet child({ props })}<Button variant="ghost" size="sm" {...props}>{fold ? '收起' : '展开'}高级</Button>{/snippet}</Collapsible.Trigger>
            <Collapsible.Content><p class="m-0 p-2 text-small">折叠内容（替代 Fold）</p></Collapsible.Content>
          </Collapsible.Root>
        </Card.Content>
      </Card.Root>
    </div>

    <div class="grid gap-4" style="grid-template-columns: 1fr 1fr">
      <Alert.Root><Info /><Alert.Title>提示</Alert.Title><Alert.Description>普通说明，非阻断。</Alert.Description></Alert.Root>
      <Alert.Root variant="destructive"><Info /><Alert.Title>出错</Alert.Title><Alert.Description>翻译服务暂时不可用，请重试。</Alert.Description></Alert.Root>
    </div>

    <div class="flex flex-wrap items-center gap-3">
      <Dialog.Root>
        <Dialog.Trigger>{#snippet child({ props })}<Button variant="outline" {...props}>打开对话框</Button>{/snippet}</Dialog.Trigger>
        <Dialog.Content>
          <Dialog.Header><Dialog.Title>对话框</Dialog.Title><Dialog.Description>右上角关闭钮的读屏名走 i18n。</Dialog.Description></Dialog.Header>
          <Dialog.Footer showCloseButton />
        </Dialog.Content>
      </Dialog.Root>
      <AlertDialog.Root>
        <AlertDialog.Trigger>{#snippet child({ props })}<Button variant="destructive" {...props}>删除示例</Button>{/snippet}</AlertDialog.Trigger>
        <AlertDialog.Content>
          <AlertDialog.Header><AlertDialog.Title>删除这个音色？</AlertDialog.Title><AlertDialog.Description>音频会从这台 Mac 上彻底删除。</AlertDialog.Description></AlertDialog.Header>
          <AlertDialog.Footer><AlertDialog.Cancel>取消</AlertDialog.Cancel><AlertDialog.Action>删除</AlertDialog.Action></AlertDialog.Footer>
        </AlertDialog.Content>
      </AlertDialog.Root>
      <Sheet.Root>
        <Sheet.Trigger>{#snippet child({ props })}<Button variant="outline" {...props}>打开侧边抽屉</Button>{/snippet}</Sheet.Trigger>
        <Sheet.Content side="right">
          <Sheet.Header><Sheet.Title>抽屉</Sheet.Title><Sheet.Description>侧边面板示例</Sheet.Description></Sheet.Header>
        </Sheet.Content>
      </Sheet.Root>
    </div>

    <div class="grid gap-4" style="grid-template-columns: 1fr 1fr">
      <Card.Root>
        <Card.Header><Card.Title>表格</Card.Title></Card.Header>
        <Card.Content>
          <Table.Root>
            <Table.Header><Table.Row><Table.Head>时间</Table.Head><Table.Head>句数</Table.Head><Table.Head>时长</Table.Head></Table.Row></Table.Header>
            <Table.Body>
              <Table.Row><Table.Cell>今天 10:02</Table.Cell><Table.Cell>128</Table.Cell><Table.Cell>41:20</Table.Cell></Table.Row>
              <Table.Row><Table.Cell>昨天 15:30</Table.Cell><Table.Cell>64</Table.Cell><Table.Cell>20:05</Table.Cell></Table.Row>
            </Table.Body>
          </Table.Root>
        </Card.Content>
      </Card.Root>
      <Card.Root>
        <Card.Header><Card.Title>空态 / 字段组 / 滚动区</Card.Title></Card.Header>
        <Card.Content class="grid gap-3">
          <Empty.Root>
            <Empty.Header>
              <Empty.Media variant="icon"><Inbox /></Empty.Media>
              <Empty.Title>还没有会议记录</Empty.Title>
              <Empty.Description>开始一次同传后会出现在这里。</Empty.Description>
            </Empty.Header>
          </Empty.Root>
          <Field.FieldSet>
            <Field.FieldLegend>字段组</Field.FieldLegend>
            <Field.FieldGroup>
              <Field.Field>
                <Field.FieldLabel for="g-f1">昵称</Field.FieldLabel>
                <Input id="g-f1" />
                <Field.FieldDescription>一句白话说明。</Field.FieldDescription>
              </Field.Field>
            </Field.FieldGroup>
          </Field.FieldSet>
          <ScrollArea class="h-20 rounded-md border" aria-label="滚动区">
            <div class="grid gap-1 p-2 text-small">
              {#each Array.from({ length: 10 }, (_, i) => i + 1) as n (n)}<span>滚动区第 {n} 行</span>{/each}
            </div>
          </ScrollArea>
        </Card.Content>
      </Card.Root>
    </div>
  </Tooltip.Provider>
</section>
