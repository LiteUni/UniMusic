#import "sapling_internal.h"

#import <Carbon/Carbon.h>

@interface SaplingAppDelegate : NSObject <NSApplicationDelegate>
@end

@implementation SaplingAppDelegate
- (NSApplicationTerminateReply)applicationShouldTerminate:(NSApplication *)sender {
  (void)sender;
  SPLQuit();
  return NSTerminateCancel;
}
@end

@interface SaplingHotKeyBox : NSObject
@property(nonatomic, assign) EventHotKeyRef ref;
@property(nonatomic, assign) uint32_t hotkeyId;
@end

@implementation SaplingHotKeyBox
- (void)dealloc {
  if (_ref != NULL) {
    UnregisterEventHotKey(_ref);
    _ref = NULL;
  }
}
@end

static NSApplicationActivationPolicy gDefaultActivationPolicy =
    NSApplicationActivationPolicyAccessory;
static SaplingAppDelegate *gDelegate = nil;
static NSMutableDictionary<NSNumber *, NSNumber *> *gHotkeyHandlers = nil;
static uint32_t gNextHotkeyId = 1;
static BOOL gHotkeyInstalled = NO;
static BOOL gAppFinishedLaunching = NO;

static BOOL HasVisibleRegularWindow(void) {
  for (NSWindow *win in NSApp.windows) {
    if (win.isVisible && ![win isKindOfClass:[NSPanel class]] &&
        (win.styleMask & NSWindowStyleMaskTitled) != 0) {
      return YES;
    }
  }
  return NO;
}

static OSStatus HotkeyCallback(EventHandlerCallRef next, EventRef event, void *userData) {
  (void)next;
  (void)userData;
  EventHotKeyID hkId;
  OSStatus err = GetEventParameter(event, kEventParamDirectObject, typeEventHotKeyID, NULL,
                                   sizeof(hkId), NULL, &hkId);
  if (err == noErr && gHotkeyHandlers != nil) {
    NSNumber *handler = gHotkeyHandlers[@(hkId.id)];
    if (handler != nil) {
      SPLPostEvent(handler.unsignedLongLongValue, "");
    }
  }
  return noErr;
}

NSApplicationActivationPolicy SPLDefaultActivationPolicy(void) { return gDefaultActivationPolicy; }

void SPLAppInit(int32_t activationPolicy) {
  switch (activationPolicy) {
    case 1:
      gDefaultActivationPolicy = NSApplicationActivationPolicyRegular;
      break;
    case 2:
      gDefaultActivationPolicy = NSApplicationActivationPolicyProhibited;
      break;
    default:
      gDefaultActivationPolicy = NSApplicationActivationPolicyAccessory;
      break;
  }
  [NSApplication sharedApplication];
  if (!HasVisibleRegularWindow()) {
    [NSApp setActivationPolicy:gDefaultActivationPolicy];
  }
  if (gDelegate == nil) {
    gDelegate = [[SaplingAppDelegate alloc] init];
    [NSApp setDelegate:gDelegate];
  }
  if (!gAppFinishedLaunching) {
    gAppFinishedLaunching = YES;
    [NSApp finishLaunching];
  }
}

static NSMenuItem *MenuActionItem(NSString *title, SEL action, NSString *key,
                                  NSEventModifierFlags mask) {
  NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:title action:action keyEquivalent:key];
  if (mask != 0) {
    item.keyEquivalentModifierMask = mask;
  }
  return item;
}

void SPLAppInstallStandardMenu(const char *titlesNl) {
  if (titlesNl == NULL) {
    return;
  }
  NSString *raw = [NSString stringWithUTF8String:titlesNl];
  if (raw == nil) {
    return;
  }
  NSArray<NSString *> *t = [raw componentsSeparatedByString:@"\n"];
  if (t.count < 8) {
    return;
  }

  NSMenu *mainMenu = [[NSMenu alloc] init];

  NSMenuItem *appItem = [[NSMenuItem alloc] init];
  NSMenu *appMenu = [[NSMenu alloc] init];
  [appMenu addItem:MenuActionItem(t[0], @selector(terminate:), @"q", 0)];
  appItem.submenu = appMenu;
  [mainMenu addItem:appItem];

  NSMenuItem *editItem = [[NSMenuItem alloc] init];
  NSMenu *editMenu = [[NSMenu alloc] initWithTitle:t[1]];
  [editMenu addItem:MenuActionItem(t[2], @selector(undo:), @"z", 0)];
  [editMenu addItem:MenuActionItem(t[3], @selector(redo:), @"z",
                                   NSEventModifierFlagCommand | NSEventModifierFlagShift)];
  [editMenu addItem:[NSMenuItem separatorItem]];
  [editMenu addItem:MenuActionItem(t[4], @selector(cut:), @"x", 0)];
  [editMenu addItem:MenuActionItem(t[5], @selector(copy:), @"c", 0)];
  [editMenu addItem:MenuActionItem(t[6], @selector(paste:), @"v", 0)];
  [editMenu addItem:MenuActionItem(t[7], @selector(selectAll:), @"a", 0)];
  editItem.submenu = editMenu;
  [mainMenu addItem:editItem];

  NSApp.mainMenu = mainMenu;
}

void SPLRelease(int64_t handle) {
  id obj = SPLGetHandle(handle);
  if (SPLHotIsReloading() &&
      (SPLWindowTryPark(obj) || SPLPanelTryPark(obj) || SPLStatusItemTryPark(obj))) {
    SPLDropHandle(handle);
    return;
  }
  if ([obj isKindOfClass:[NSTimer class]]) {
    [(NSTimer *)obj invalidate];
  } else if ([obj isKindOfClass:[SaplingHotKeyBox class]]) {
    SaplingHotKeyBox *box = (SaplingHotKeyBox *)obj;
    if (gHotkeyHandlers != nil) {
      [gHotkeyHandlers removeObjectForKey:@(box.hotkeyId)];
    }
  } else if ([obj isKindOfClass:[NSStatusItem class]]) {
    [[NSStatusBar systemStatusBar] removeStatusItem:(NSStatusItem *)obj];
  } else if ([obj isKindOfClass:[NSWindow class]]) {
    [(NSWindow *)obj orderOut:nil];
  }
  SPLDropHandle(handle);
}

int64_t SPLTimerStart(int64_t ms, bool repeat, uint64_t handler) {
  SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
  NSTimeInterval interval = ms > 0 ? (double)ms / 1000.0 : 0.0;
  NSTimer *timer = [NSTimer scheduledTimerWithTimeInterval:interval
                                                    target:target
                                                  selector:@selector(fireTimer:)
                                                  userInfo:nil
                                                   repeats:repeat ? YES : NO];
  [[NSRunLoop mainRunLoop] addTimer:timer forMode:NSRunLoopCommonModes];
  return SPLPutHandle(timer);
}

void SPLTimerStop(int64_t handle) { SPLRelease(handle); }

// Modifier bitflags from Narra: 1=Cmd, 2=Opt, 4=Ctrl, 8=Shift
static UInt32 CarbonModifiers(int32_t modifiers) {
  UInt32 out = 0;
  if ((modifiers & 1) != 0) {
    out |= cmdKey;
  }
  if ((modifiers & 2) != 0) {
    out |= optionKey;
  }
  if ((modifiers & 4) != 0) {
    out |= controlKey;
  }
  if ((modifiers & 8) != 0) {
    out |= shiftKey;
  }
  return out;
}

int64_t SPLHotkeyRegister(int32_t keyCode, int32_t modifiers, uint64_t handler) {
  if (!gHotkeyInstalled) {
    gHotkeyHandlers = [[NSMutableDictionary alloc] init];
    EventTypeSpec spec = {kEventClassKeyboard, kEventHotKeyPressed};
    InstallApplicationEventHandler(&HotkeyCallback, 1, &spec, NULL, NULL);
    gHotkeyInstalled = YES;
  }
  uint32_t hkIdNum = gNextHotkeyId++;
  EventHotKeyID hkId = {0x5341504CU, hkIdNum};  // 'SAPL'
  EventHotKeyRef ref = NULL;
  OSStatus err = RegisterEventHotKey((UInt32)keyCode, CarbonModifiers(modifiers), hkId,
                                     GetApplicationEventTarget(), 0, &ref);
  if (err != noErr || ref == NULL) {
    return 0;
  }
  gHotkeyHandlers[@(hkIdNum)] = @(handler);
  SaplingHotKeyBox *box = [[SaplingHotKeyBox alloc] init];
  box.ref = ref;
  box.hotkeyId = hkIdNum;
  return SPLPutHandle(box);
}
