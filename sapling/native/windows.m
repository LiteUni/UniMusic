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

int64_t SPLWindowCreate(const char *title, double width, double height, bool resizable,
                        uint64_t closeHandler) {
  CGFloat w = width > 0.0 ? (CGFloat)width : 720.0;
  CGFloat h = height > 0.0 ? (CGFloat)height : 520.0;
  NSWindowStyleMask mask =
      NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskMiniaturizable;
  if (resizable) {
    mask |= NSWindowStyleMaskResizable;
  }

  SaplingWindow *win = [[SaplingWindow alloc] initWithContentRect:NSMakeRect(0.0, 0.0, w, h)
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
  [win setContentSize:NSMakeSize(win.targetWidth, win.targetHeight)];
}

int64_t SPLWindowCreateSettings(const char *title, double width, double height) {
  CGFloat w = width > 0.0 ? (CGFloat)width : 580.0;
  CGFloat h = height > 0.0 ? (CGFloat)height : 440.0;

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
  win.title = SPLStringFromUTF8(title);
  win.releasedWhenClosed = NO;
  win.delegate = win;
  [win setContentSize:NSMakeSize(w, h)];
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
}

void SPLWindowShow(int64_t winHandle) {
  id obj = SPLGetHandle(winHandle);
  if (![obj isKindOfClass:[NSWindow class]]) {
    return;
  }
  NSWindow *win = (NSWindow *)obj;
  [NSApp setActivationPolicy:NSApplicationActivationPolicyRegular];
  if (!win.isVisible) {
    [win center];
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
