#include <mupdf/fitz.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>
static double now(void){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec*1e3+t.tv_nsec/1e6;}
int main(int argc,char**argv){
  fz_context*ctx=fz_new_context(NULL,NULL,FZ_STORE_DEFAULT);fz_register_document_handlers(ctx);
  fz_try(ctx){
    fz_document*doc=fz_open_document(ctx,argv[1]);int pn=atoi(argv[2])-1;float z=atof(argv[3]);
    double t0=now();
    fz_pixmap*a=fz_new_pixmap_from_page_number(ctx,doc,pn,fz_scale(z,z),fz_device_rgb(ctx),0);
    double t1=now();
    if(argc>5)fz_save_pixmap_as_png(ctx,a,argv[5]);
    fz_image*im=fz_new_image_from_file(ctx,argv[4]);fz_pixmap*b0=fz_get_pixmap_from_image(ctx,im,NULL,NULL,NULL,NULL);
    fz_pixmap*b=fz_convert_pixmap(ctx,b0,fz_device_rgb(ctx),NULL,NULL,fz_default_color_params,0);
    if(a->w!=b->w||a->h!=b->h){printf("SIZE ref=%dx%d got=%dx%d mupdf_ms=%.0f\n",a->w,a->h,b->w,b->h,t1-t0);}
    else{long n=(long)a->w*a->h,big=0,ink=0;double sum=0;long*rows=calloc(a->h,sizeof(long));long*cols=calloc(a->w,sizeof(long));
      for(int y=0;y<a->h;y++)for(int x=0;x<a->w;x++){unsigned char*p=a->samples+(size_t)y*a->stride+x*a->n,*q=b->samples+(size_t)y*b->stride+x*b->n;int d=0,dark=0;
        for(int k=0;k<3;k++){int e=abs(p[k]-q[k]);if(e>d)d=e;if(p[k]<128)dark=1;}sum+=d;if(d>64){big++;rows[y]++;cols[x]++;}if(dark)ink++;}
      {int by=0,bx=0;long best=-1,cur=0;int H=200<a->h?200:a->h,W=500<a->w?500:a->w;for(int y=0;y<a->h;y++){cur+=rows[y];if(y>=H)cur-=rows[y-H];if(cur>best){best=cur;by=y-H+1<0?0:y-H+1;}}best=-1;cur=0;for(int x=0;x<a->w;x++){cur+=cols[x];if(x>=W)cur-=cols[x-W];if(cur>best){best=cur;bx=x-W+1<0?0:x-W+1;}}printf("BAND %d %d %d %d\n",bx,by,W,H);}
      printf("OK %dx%d mean_diff=%.3f big_diff_px=%.3f%% ink_px=%.2f%% mupdf_ms=%.0f\n",a->w,a->h,sum/n,100.0*big/n,100.0*ink/n,t1-t0);}
  }fz_catch(ctx){printf("ERR %s\n",fz_caught_message(ctx));return 1;}
  return 0;}
