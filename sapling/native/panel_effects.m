#import "motion.h"
#import "sapling_internal.h"

#import <objc/runtime.h>

BOOL SPLHitVisibleSurface(NSView *view, NSPoint windowPoint, BOOL *foundAny) {
  if (view == nil) {
    return NO;
  }
  BOOL isSurface = SPLIsViewInteractiveSurface(view);
  if (isSurface) {
    *foundAny = YES;
  }
  if (view.hidden || [objc_getAssociatedObject(view, kSaplingClosingKey) boolValue]) {
    return NO;
  }
  if (isSurface) {
    NSPoint local = [view convertPoint:windowPoint fromView:nil];
    if (NSPointInRect(local, view.bounds)) {
      return YES;
    }
  }
  for (NSView *sub in view.subviews) {
    if (SPLHitVisibleSurface(sub, windowPoint, foundAny)) {
      return YES;
    }
  }
  return NO;
}

static void CollectEntranceViews(NSView *view, NSMutableArray<NSView *> *out) {
  if (view == nil || view.hidden) {
    return;
  }
  if (SPLViewPanelEntranceOrder(view) >= 0) {
    [out addObject:view];
    return;
  }
  for (NSView *sub in view.subviews) {
    CollectEntranceViews(sub, out);
  }
}

void SPLAnimatePanelEntranceViews(NSView *hostedView, CALayer *hostLayer) {
  if (hostedView == nil || hostLayer == nil) {
    return;
  }
  NSMutableArray<NSView *> *items = [[NSMutableArray alloc] init];
  CollectEntranceViews(hostedView, items);
  if (items.count == 0) {
    return;
  }
  [items sortUsingComparator:^NSComparisonResult(NSView *a, NSView *b) {
    NSInteger oa = SPLViewPanelEntranceOrder(a);
    NSInteger ob = SPLViewPanelEntranceOrder(b);
    if (oa < ob) {
      return NSOrderedAscending;
    }
    if (oa > ob) {
      return NSOrderedDescending;
    }
    CGFloat ax = [a convertRect:a.bounds toView:hostedView].origin.x;
    CGFloat bx = [b convertRect:b.bounds toView:hostedView].origin.x;
    if (ax < bx) {
      return NSOrderedAscending;
    }
    if (ax > bx) {
      return NSOrderedDescending;
    }
    return NSOrderedSame;
  }];
  CFTimeInterval baseTime = [hostLayer convertTime:CACurrentMediaTime() fromLayer:nil];
  for (NSUInteger i = 0; i < items.count; i++) {
    NSView *item = items[i];
    item.wantsLayer = YES;
    CALayer *layer = item.layer;
    if (layer == nil) {
      continue;
    }
    [layer removeAnimationForKey:@"saplingPanelItemEnter"];
    layer.transform = CATransform3DIdentity;
    CGFloat dx = -(14.0 + ((CGFloat)i * 5.0));
    CATransform3D fromT = SPLCenteredTransform(layer.bounds, 0.72, dx, 0.0);
    CASpringAnimation *anim =
        SPLSpringAnimation(@"transform", [NSValue valueWithCATransform3D:fromT],
                           [NSValue valueWithCATransform3D:CATransform3DIdentity],
                           kSaplingPanelIntro, kSaplingPanelOrbBounce);
    anim.beginTime = baseTime + (0.024 * (double)(i + 1));
    anim.fillMode = kCAFillModeBackwards;
    anim.removedOnCompletion = YES;
    [layer addAnimation:anim forKey:@"saplingPanelItemEnter"];
  }
}

@interface SaplingPanelHostView : NSView
@end

@implementation SaplingPanelHostView
- (BOOL)isFlipped {
  return YES;
}

- (NSView *)hitTest:(NSPoint)point {
  NSView *hit = [super hitTest:point];
  return hit == self ? nil : hit;
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if ([super performKeyEquivalent:event]) {
    return YES;
  }
  return SPLDispatchSubtreeKeyEquivalent(self, event);
}
@end

NSView *SPLPanelCreateHostView(NSRect frame) {
  SaplingPanelHostView *host = [[SaplingPanelHostView alloc] initWithFrame:frame];
  host.translatesAutoresizingMaskIntoConstraints = YES;
  host.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
  host.wantsLayer = YES;
  host.layer.masksToBounds = NO;
  host.layer.backgroundColor = nil;
  return host;
}
