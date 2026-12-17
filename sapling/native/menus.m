#import "sapling_internal.h"

#include <math.h>

#import <objc/runtime.h>

static const void *const kMenuTargetKey = (const void *)&kMenuTargetKey;
static const void *const kStatusCustomViewKey = (const void *)&kStatusCustomViewKey;
static NSMutableArray<NSStatusItem *> *gParkedStatusItems = nil;

// Modifier bitflags from Narra: 1=Cmd, 2=Opt, 4=Ctrl, 8=Shift
static NSEventModifierFlags MenuModifiers(int32_t modifiers) {
  NSEventModifierFlags flags = 0;
  if ((modifiers & 1) != 0) {
    flags |= NSEventModifierFlagCommand;
  }
  if ((modifiers & 2) != 0) {
    flags |= NSEventModifierFlagOption;
  }
  if ((modifiers & 4) != 0) {
    flags |= NSEventModifierFlagControl;
  }
  if ((modifiers & 8) != 0) {
    flags |= NSEventModifierFlagShift;
  }
  return flags;
}

static void DetachStatusCustomView(NSStatusItem *item) {
  NSView *existing = objc_getAssociatedObject(item, kStatusCustomViewKey);
  if (existing != nil) {
    [existing removeFromSuperview];
    objc_setAssociatedObject(item, kStatusCustomViewKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
  if (item.button != nil) {
    [item.button setContentHuggingPriority:NSLayoutPriorityDefaultLow
                            forOrientation:NSLayoutConstraintOrientationVertical];
  }
}

BOOL SPLStatusItemTryPark(id obj) {
  if (![obj isKindOfClass:[NSStatusItem class]]) {
    return NO;
  }
  if (gParkedStatusItems == nil) {
    gParkedStatusItems = [[NSMutableArray alloc] init];
  }
  NSStatusItem *item = (NSStatusItem *)obj;
  DetachStatusCustomView(item);
  item.menu = nil;
  [gParkedStatusItems addObject:item];
  return YES;
}

void SPLStatusItemFlushRecycled(void) {
  for (NSStatusItem *item in gParkedStatusItems) {
    DetachStatusCustomView(item);
    item.menu = nil;
    [[NSStatusBar systemStatusBar] removeStatusItem:item];
  }
  [gParkedStatusItems removeAllObjects];
}

int64_t SPLStatusItemCreate(void) {
  if (gParkedStatusItems.count > 0) {
    NSStatusItem *item = gParkedStatusItems.firstObject;
    [gParkedStatusItems removeObjectAtIndex:0];
    return SPLPutHandle(item);
  }
  NSStatusItem *item =
      [[NSStatusBar systemStatusBar] statusItemWithLength:NSVariableStatusItemLength];
  return SPLPutHandle(item);
}

void SPLStatusItemSetTitle(int64_t handle, const char *title) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSStatusItem class]]) {
    return;
  }
  NSStatusItem *item = (NSStatusItem *)obj;
  DetachStatusCustomView(item);
  item.length = NSVariableStatusItemLength;
  if (item.button != nil) {
    item.button.image = nil;
    item.button.title = SPLStringFromUTF8(title);
  }
}

void SPLStatusItemSetSymbol(int64_t handle, const char *symbolName,
                            const char *accessibilityLabel) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSStatusItem class]]) {
    return;
  }
  NSStatusItem *item = (NSStatusItem *)obj;
  DetachStatusCustomView(item);
  item.length = NSVariableStatusItemLength;
  if (item.button == nil) {
    return;
  }
  NSString *name = SPLStringFromUTF8(symbolName);
  item.button.title = @"";
  if (name.length > 0) {
    NSString *label = SPLStringFromUTF8(accessibilityLabel);
    NSImage *img = [NSImage imageWithSystemSymbolName:name
                             accessibilityDescription:(label.length > 0 ? label : nil)];
    [img setTemplate:YES];
    item.button.image = img;
  } else {
    item.button.image = nil;
  }
}

void SPLStatusItemSetCustomView(int64_t statusHandle, int64_t viewHandle, double fixedWidth) {
  id obj = SPLGetHandle(statusHandle);
  if (![obj isKindOfClass:[NSStatusItem class]]) {
    return;
  }
  NSStatusItem *item = (NSStatusItem *)obj;
  if (item.button == nil) {
    return;
  }
  NSView *customView = SPLResolveView(viewHandle);
  if (customView == nil || fixedWidth <= 0.0) {
    DetachStatusCustomView(item);
    item.length = NSVariableStatusItemLength;
    return;
  }
  if (fabs(item.length - (CGFloat)fixedWidth) > 0.25) {
    item.length = (CGFloat)fixedWidth;
  }
  if (item.button.title.length > 0) {
    item.button.title = @"";
  }
  if (item.button.image != nil) {
    item.button.image = nil;
  }
  NSView *prev = objc_getAssociatedObject(item, kStatusCustomViewKey);
  if (prev != customView) {
    // Keep vertical hugging below the status bar wrapper's 250-priority height constraint
    [item.button setContentHuggingPriority:1.0F
                            forOrientation:NSLayoutConstraintOrientationVertical];
    if (prev != nil) {
      [prev removeFromSuperview];
    }
    customView.translatesAutoresizingMaskIntoConstraints = NO;
    [item.button addSubview:customView];
    [NSLayoutConstraint activateConstraints:@[
      [customView.leadingAnchor constraintEqualToAnchor:item.button.leadingAnchor],
      [customView.trailingAnchor constraintEqualToAnchor:item.button.trailingAnchor],
      [customView.topAnchor constraintEqualToAnchor:item.button.topAnchor],
      [customView.bottomAnchor constraintEqualToAnchor:item.button.bottomAnchor],
    ]];
    [item.button layoutSubtreeIfNeeded];
    objc_setAssociatedObject(item, kStatusCustomViewKey, customView,
                             OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
}

void SPLStatusItemSetMenu(int64_t handle, int64_t menuHandle) {
  id obj = SPLGetHandle(handle);
  id menuObj = SPLGetHandle(menuHandle);
  if ([obj isKindOfClass:[NSStatusItem class]]) {
    ((NSStatusItem *)obj).menu = [menuObj isKindOfClass:[NSMenu class]] ? (NSMenu *)menuObj : nil;
  }
}

int64_t SPLMenuCreate(void) {
  NSMenu *menu = [[NSMenu alloc] initWithTitle:@""];
  menu.autoenablesItems = NO;
  return SPLPutHandle(menu);
}

void SPLMenuSetItems(int64_t menuHandle, const int64_t *itemHandles, int64_t count) {
  id obj = SPLGetHandle(menuHandle);
  if (![obj isKindOfClass:[NSMenu class]]) {
    return;
  }
  NSMenu *menu = (NSMenu *)obj;
  [menu removeAllItems];
  if (count <= 0 || itemHandles == NULL) {
    return;
  }
  for (int64_t i = 0; i < count; i++) {
    id itemObj = SPLGetHandle(itemHandles[i]);
    if ([itemObj isKindOfClass:[NSMenuItem class]]) {
      [menu addItem:(NSMenuItem *)itemObj];
    }
  }
}

int64_t SPLMenuItemCreate(const char *title, const char *keyEquiv, int32_t modifiers,
                          uint64_t handler) {
  NSString *str = SPLStringFromUTF8(title);
  NSString *key = SPLStringFromUTF8(keyEquiv);
  NSMenuItem *item = [[NSMenuItem alloc] initWithTitle:str action:nil keyEquivalent:key];
  if (key.length > 0 && modifiers != 0) {
    item.keyEquivalentModifierMask = MenuModifiers(modifiers);
  }
  if (handler != 0) {
    SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
    item.target = target;
    item.action = @selector(fire:);
    objc_setAssociatedObject(item, kMenuTargetKey, target, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  } else {
    item.enabled = NO;
  }
  return SPLPutHandle(item);
}

void SPLMenuItemSetTitle(int64_t handle, const char *title) {
  id obj = SPLGetHandle(handle);
  if ([obj isKindOfClass:[NSMenuItem class]]) {
    ((NSMenuItem *)obj).title = SPLStringFromUTF8(title);
  }
}

void SPLMenuItemSetEnabled(int64_t handle, bool enabled) {
  id obj = SPLGetHandle(handle);
  if ([obj isKindOfClass:[NSMenuItem class]]) {
    ((NSMenuItem *)obj).enabled = enabled ? YES : NO;
  }
}

void SPLMenuItemSetState(int64_t handle, int32_t state) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSMenuItem class]]) {
    return;
  }
  NSMenuItem *item = (NSMenuItem *)obj;
  if (state > 0) {
    item.state = NSControlStateValueOn;
  } else if (state < 0) {
    item.state = NSControlStateValueMixed;
  } else {
    item.state = NSControlStateValueOff;
  }
}

void SPLMenuItemSetSubmenu(int64_t handle, int64_t submenuHandle) {
  id obj = SPLGetHandle(handle);
  id subObj = SPLGetHandle(submenuHandle);
  if (![obj isKindOfClass:[NSMenuItem class]]) {
    return;
  }
  NSMenuItem *item = (NSMenuItem *)obj;
  NSMenu *sub = [subObj isKindOfClass:[NSMenu class]] ? (NSMenu *)subObj : nil;
  item.submenu = sub;
  if (sub != nil) {
    item.enabled = YES;
  }
}

int64_t SPLMenuHeaderCreate(const char *title) {
  return SPLPutHandle([NSMenuItem sectionHeaderWithTitle:SPLStringFromUTF8(title)]);
}

int64_t SPLMenuSeparatorCreate(void) { return SPLPutHandle([NSMenuItem separatorItem]); }
