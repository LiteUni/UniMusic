#import "sapling_internal.h"

#include <math.h>

static void RestorePolicyIfNoRegularWindows(NSWindow *closingWindow) {
  for (NSWindow *win in NSApp.windows) {
    if (win == closingWindow || !win.isVisible || [win isKindOfClass:[NSPanel class]]) {
      continue;
    }
    if ((win.styleMask & NSWindowStyleMaskTitled) != 0) {
      return;
    }
  }
  [NSApp setActivationPolicy:SPLDefaultActivationPolicy()];
}

@interface SaplingWindow : NSWindow <NSWindowDelegate>
@property(nonatomic, assign) uint64_t closeHandler;
@property(nonatomic, assign) CGFloat targetWidth;
@property(nonatomic, assign) CGFloat targetHeight;
@property(nonatomic, assign) BOOL preserveFrameOnSetContent;
@property(nonatomic, assign) BOOL hasRestoredFrame;
@end

@implementation SaplingWindow
- (void)windowWillClose:(NSNotification *)notification {
  (void)notification;
  RestorePolicyIfNoRegularWindows(self);
  if (self.closeHandler != 0) {
    SPLPostEvent(self.closeHandler, "");
  }
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLDispatchSubtreeKeyEquivalent(self.contentView, event);
}
@end

@interface SaplingSettingsWindow : NSWindow <NSWindowDelegate>
@property(nonatomic, strong) NSTabViewController *tabs;
@property(nonatomic, assign) CGFloat targetWidth;
@property(nonatomic, assign) CGFloat targetHeight;
@property(nonatomic, assign) NSInteger savedTabIndex;
@property(nonatomic, assign) BOOL pendingRestoreVisible;
@property(nonatomic, assign) NSRect savedFrame;
@property(nonatomic, assign) BOOL hasSavedFrame;
@end

@implementation SaplingSettingsWindow
- (void)windowWillClose:(NSNotification *)notification {
  (void)notification;
  RestorePolicyIfNoRegularWindows(self);
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLDispatchSubtreeKeyEquivalent(self.contentView, event);
}
@end

static NSMutableArray<SaplingWindow *> *gParkedWindows = nil;
static NSMutableArray<SaplingSettingsWindow *> *gParkedSettingsWindows = nil;
static NSMutableArray<SaplingSettingsWindow *> *gRestoringSettingsWindows = nil;
static NSMutableArray<NSDictionary *> *gImportedWindowsMeta = nil;
static NSMutableArray<NSDictionary *> *gImportedSettingsMeta = nil;

static void EnsureWindowTables(void) {
  if (gParkedWindows == nil) {
    gParkedWindows = [[NSMutableArray alloc] init];
  }
  if (gParkedSettingsWindows == nil) {
    gParkedSettingsWindows = [[NSMutableArray alloc] init];
  }
  if (gRestoringSettingsWindows == nil) {
    gRestoringSettingsWindows = [[NSMutableArray alloc] init];
  }
}

BOOL SPLWindowTryPark(id obj) {
  EnsureWindowTables();
  if ([obj isKindOfClass:[SaplingWindow class]]) {
    SaplingWindow *win = (SaplingWindow *)obj;
    win.closeHandler = 0;
    [gParkedWindows addObject:win];
    return YES;
  }
  if ([obj isKindOfClass:[SaplingSettingsWindow class]]) {
    SaplingSettingsWindow *win = (SaplingSettingsWindow *)obj;
    win.savedTabIndex = win.tabs.selectedTabViewItemIndex;
    [gParkedSettingsWindows addObject:win];
    return YES;
  }
  return NO;
}

NSDictionary *SPLWindowExportShellMeta(void) {
  EnsureWindowTables();
  NSMutableArray<NSDictionary *> *wins = [[NSMutableArray alloc] init];
  for (SaplingWindow *win in gParkedWindows) {
    [wins addObject:@{
      @"frame" : NSStringFromRect(win.frame),
    }];
  }
  NSMutableArray<NSDictionary *> *settings = [[NSMutableArray alloc] init];
  for (SaplingSettingsWindow *win in gParkedSettingsWindows) {
    [settings addObject:@{
      @"frame" : NSStringFromRect(win.frame),
      @"visible" : @(win.isVisible ? YES : NO),
      @"selectedTab" : @(win.savedTabIndex),
    }];
  }
  return @{
    @"windows" : wins,
    @"settings" : settings,
  };
}

void SPLWindowImportShellMeta(NSDictionary *meta) {
  gImportedWindowsMeta = nil;
  gImportedSettingsMeta = nil;
  if (![meta isKindOfClass:[NSDictionary class]]) {
    return;
  }
  id wins = meta[@"windows"];
  if ([wins isKindOfClass:[NSArray class]]) {
    gImportedWindowsMeta = [(NSArray *)wins mutableCopy];
  }
  id settings = meta[@"settings"];
  if ([settings isKindOfClass:[NSArray class]]) {
    gImportedSettingsMeta = [(NSArray *)settings mutableCopy];
  }
}

void SPLWindowFlushRecycled(void) {
  EnsureWindowTables();
  for (SaplingWindow *win in gParkedWindows) {
    win.closeHandler = 0;
    [win orderOut:nil];
    win.contentView = nil;
  }
  [gParkedWindows removeAllObjects];

  for (SaplingSettingsWindow *win in gParkedSettingsWindows) {
    [win orderOut:nil];
    while (win.tabs.tabViewItems.count > 0) {
      [win.tabs removeTabViewItem:win.tabs.tabViewItems.lastObject];
    }
  }
  [gParkedSettingsWindows removeAllObjects];

  for (SaplingSettingsWindow *win in gRestoringSettingsWindows) {
    if (win.pendingRestoreVisible) {
      [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
      if (win.hasSavedFrame) {
        [win setFrame:win.savedFrame display:YES];
      }
      [win orderFrontRegardless];
    } else if (win.hasSavedFrame && win.isVisible) {
      [win setFrameTopLeftPoint:NSMakePoint(NSMinX(win.savedFrame), NSMaxY(win.savedFrame))];
    }
    win.pendingRestoreVisible = NO;
    win.hasSavedFrame = NO;
  }
  [gRestoringSettingsWindows removeAllObjects];
  gImportedWindowsMeta = nil;
  gImportedSettingsMeta = nil;
}

int64_t SPLWindowCreate(const char *title, double width, double height, bool resizable,
                        uint64_t closeHandler) {
  EnsureWindowTables();
  CGFloat w = width > 0.0 ? (CGFloat)width : 720.0;
  CGFloat h = height > 0.0 ? (CGFloat)height : 520.0;
  NSWindowStyleMask mask =
      NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable;
  if (resizable) {
    mask |= NSWindowStyleMaskResizable;
  }

  SaplingWindow *win = nil;
  if (gParkedWindows.count > 0) {
    win = gParkedWindows.firstObject;
    [gParkedWindows removeObjectAtIndex:0];
    BOOL sizeUnchanged = fabs(win.targetWidth - w) < 0.5 && fabs(win.targetHeight - h) < 0.5;
    win.styleMask = mask;
    win.closeHandler = closeHandler;
    win.targetWidth = w;
    win.targetHeight = h;
    win.title = SPLStringFromUTF8(title);
    win.contentMinSize = resizable ? NSMakeSize(fmin(w, 640.0), fmin(h, 460.0)) : NSZeroSize;
    win.preserveFrameOnSetContent = win.isVisible && (resizable || sizeUnchanged);
    return SPLPutHandle(win);
  }

  win = [[SaplingWindow alloc] initWithContentRect:NSMakeRect(0.0, 0.0, w, h)
                                         styleMask:mask
                                           backing:NSBackingStoreBuffered
                                             defer:NO];
  win.closeHandler = closeHandler;
  win.targetWidth = w;
  win.targetHeight = h;
  win.title = SPLStringFromUTF8(title);
  win.releasedWhenClosed = NO;
  win.delegate = win;
  if (resizable) {
    win.contentMinSize = NSMakeSize(fmin(w, 640.0), fmin(h, 460.0));
  }
  [win setContentSize:NSMakeSize(w, h)];
  if (gImportedWindowsMeta.count > 0) {
    NSDictionary *meta = gImportedWindowsMeta.firstObject;
    [gImportedWindowsMeta removeObjectAtIndex:0];
    if ([meta isKindOfClass:[NSDictionary class]]) {
      NSString *frameStr = meta[@"frame"];
      if ([frameStr isKindOfClass:[NSString class]]) {
        NSRect saved = NSRectFromString(frameStr);
        if (!NSIsEmptyRect(saved)) {
          [win setFrame:saved display:NO];
          win.hasRestoredFrame = YES;
          win.preserveFrameOnSetContent = resizable;
        }
      }
    }
  }
  return SPLPutHandle(win);
}

void SPLWindowSetContent(int64_t winHandle, int64_t viewHandle) {
  id winObj = SPLGetHandle(winHandle);
  NSView *view = SPLResolveView(viewHandle);
  if (![winObj isKindOfClass:[SaplingWindow class]] || view == nil) {
    return;
  }
  SaplingWindow *win = (SaplingWindow *)winObj;
  NSView *container =
      [[NSView alloc] initWithFrame:NSMakeRect(0.0, 0.0, win.targetWidth, win.targetHeight)];
  view.translatesAutoresizingMaskIntoConstraints = NO;
  [container addSubview:view];
  NSLayoutConstraint *bottomEq = [view.bottomAnchor constraintEqualToAnchor:container.bottomAnchor];
  bottomEq.priority = NSLayoutPriorityDefaultLow;
  [NSLayoutConstraint activateConstraints:@[
    [view.topAnchor constraintEqualToAnchor:container.topAnchor],
    [view.leadingAnchor constraintEqualToAnchor:container.leadingAnchor],
    [view.trailingAnchor constraintEqualToAnchor:container.trailingAnchor],
    [view.bottomAnchor constraintLessThanOrEqualToAnchor:container.bottomAnchor],
    bottomEq,
  ]];
  win.contentView = container;
  if (win.preserveFrameOnSetContent) {
    win.preserveFrameOnSetContent = NO;
  } else if (win.isVisible) {
    NSRect prevFrame = win.frame;
    NSPoint topLeft = NSMakePoint(NSMinX(prevFrame), NSMaxY(prevFrame));
    [win setContentSize:NSMakeSize(win.targetWidth, win.targetHeight)];
    [win setFrameTopLeftPoint:topLeft];
  } else {
    [win setContentSize:NSMakeSize(win.targetWidth, win.targetHeight)];
  }
}

void SPLWindowSetTitle(int64_t winHandle, const char *title) {
  id obj = SPLGetHandle(winHandle);
  if (![obj isKindOfClass:[NSWindow class]]) {
    return;
  }
  NSWindow *win = (NSWindow *)obj;
  NSString *nextTitle = SPLStringFromUTF8(title);
  if (![win.title isEqualToString:nextTitle]) {
    win.title = nextTitle;
  }
}

int64_t SPLWindowCreateSettings(const char *title, double width, double height) {
  EnsureWindowTables();
  CGFloat w = width > 0.0 ? (CGFloat)width : 580.0;
  CGFloat h = height > 0.0 ? (CGFloat)height : 440.0;

  if (gParkedSettingsWindows.count > 0) {
    SaplingSettingsWindow *win = gParkedSettingsWindows.firstObject;
    [gParkedSettingsWindows removeObjectAtIndex:0];
    if (win.isVisible) {
      win.savedFrame = win.frame;
      win.hasSavedFrame = YES;
    } else {
      win.hasSavedFrame = NO;
    }
    win.pendingRestoreVisible = NO;
    while (win.tabs.tabViewItems.count > 0) {
      [win.tabs removeTabViewItem:win.tabs.tabViewItems.lastObject];
    }
    win.targetWidth = w;
    win.targetHeight = h;
    win.title = SPLStringFromUTF8(title);
    [gRestoringSettingsWindows addObject:win];
    return SPLPutHandle(win);
  }

  NSTabViewController *tabs = [[NSTabViewController alloc] init];
  tabs.tabStyle = NSTabViewControllerTabStyleToolbar;

  SaplingSettingsWindow *win = [[SaplingSettingsWindow alloc]
      initWithContentRect:NSMakeRect(0.0, 0.0, w, h)
                styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable |
                          NSWindowStyleMaskMiniaturizable
                  backing:NSBackingStoreBuffered
                    defer:NO];
  win.contentViewController = tabs;
  win.tabs = tabs;
  win.targetWidth = w;
  win.targetHeight = h;
  win.savedTabIndex = -1;
  win.title = SPLStringFromUTF8(title);
  win.releasedWhenClosed = NO;
  win.delegate = win;
  [win setContentSize:NSMakeSize(w, h)];

  if (gImportedSettingsMeta.count > 0) {
    NSDictionary *meta = gImportedSettingsMeta.firstObject;
    [gImportedSettingsMeta removeObjectAtIndex:0];
    if ([meta isKindOfClass:[NSDictionary class]]) {
      id tabNum = meta[@"selectedTab"];
      if ([tabNum isKindOfClass:[NSNumber class]]) {
        win.savedTabIndex = [(NSNumber *)tabNum integerValue];
      }
      NSString *frameStr = meta[@"frame"];
      if ([frameStr isKindOfClass:[NSString class]]) {
        NSRect saved = NSRectFromString(frameStr);
        if (!NSIsEmptyRect(saved)) {
          win.savedFrame = saved;
          win.hasSavedFrame = YES;
        }
      }
      id visNum = meta[@"visible"];
      if ([visNum isKindOfClass:[NSNumber class]] && [(NSNumber *)visNum boolValue]) {
        win.pendingRestoreVisible = YES;
        [gRestoringSettingsWindows addObject:win];
      }
    }
  }
  return SPLPutHandle(win);
}

void SPLWindowAddTab(int64_t winHandle, const char *title, const char *symbolName,
                     int64_t viewHandle) {
  id winObj = SPLGetHandle(winHandle);
  NSView *view = SPLResolveView(viewHandle);
  if (![winObj isKindOfClass:[SaplingSettingsWindow class]] || view == nil) {
    return;
  }
  SaplingSettingsWindow *win = (SaplingSettingsWindow *)winObj;
  NSViewController *vc = [[NSViewController alloc] init];
  NSView *container =
      [[NSView alloc] initWithFrame:NSMakeRect(0.0, 0.0, win.targetWidth, win.targetHeight)];
  view.translatesAutoresizingMaskIntoConstraints = NO;
  [container addSubview:view];
  [NSLayoutConstraint activateConstraints:@[
    [view.topAnchor constraintEqualToAnchor:container.topAnchor],
    [view.leadingAnchor constraintEqualToAnchor:container.leadingAnchor],
    [view.trailingAnchor constraintEqualToAnchor:container.trailingAnchor],
    [view.bottomAnchor constraintLessThanOrEqualToAnchor:container.bottomAnchor],
  ]];
  vc.view = container;
  NSString *label = SPLStringFromUTF8(title);
  vc.title = label;
  NSTabViewItem *item = [NSTabViewItem tabViewItemWithViewController:vc];
  item.label = label;
  NSString *sym = SPLStringFromUTF8(symbolName);
  if (sym.length > 0) {
    item.image = [NSImage imageWithSystemSymbolName:sym accessibilityDescription:label];
  }
  [win.tabs addTabViewItem:item];
  if (win.savedTabIndex >= 0 && (NSInteger)win.tabs.tabViewItems.count == win.savedTabIndex + 1) {
    win.tabs.selectedTabViewItemIndex = win.savedTabIndex;
    win.savedTabIndex = -1;
  }
}

void SPLSettingsWindowSetTabTitle(int64_t winHandle, int32_t tabIndex, const char *title) {
  id obj = SPLGetHandle(winHandle);
  if (![obj isKindOfClass:[SaplingSettingsWindow class]]) {
    return;
  }
  SaplingSettingsWindow *win = (SaplingSettingsWindow *)obj;
  NSArray<NSTabViewItem *> *tabItems = win.tabs.tabViewItems;
  if (tabIndex < 0 || tabIndex >= (int32_t)tabItems.count) {
    return;
  }
  NSString *label = SPLStringFromUTF8(title);
  NSTabViewItem *item = tabItems[(NSUInteger)tabIndex];
  item.label = label;
  item.viewController.title = label;
  for (NSToolbarItem *tbItem in win.toolbar.items) {
    if ([tbItem.itemIdentifier isEqual:item.identifier]) {
      tbItem.label = label;
      tbItem.paletteLabel = label;
      break;
    }
  }
}

void SPLWindowShow(int64_t winHandle) {
  id obj = SPLGetHandle(winHandle);
  if (![obj isKindOfClass:[NSWindow class]]) {
    return;
  }
  NSWindow *win = (NSWindow *)obj;
  if (win.isVisible) {
    if (!SPLHotIsRestoring()) {
      [NSApp activate];
      [win makeKeyAndOrderFront:nil];
      [win orderFrontRegardless];
    }
    return;
  }
  [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
  if ([win isKindOfClass:[SaplingWindow class]] && ((SaplingWindow *)win).hasRestoredFrame) {
    ((SaplingWindow *)win).hasRestoredFrame = NO;
  } else {
    [win center];
  }
  if (SPLHotIsRestoring()) {
    [win orderFrontRegardless];
    return;
  }
  [NSApp activate];
  [win makeKeyAndOrderFront:nil];
  [win orderFrontRegardless];
}

void SPLWindowHide(int64_t winHandle) {
  id obj = SPLGetHandle(winHandle);
  if (![obj isKindOfClass:[NSWindow class]]) {
    return;
  }
  [(NSWindow *)obj orderOut:nil];
}
